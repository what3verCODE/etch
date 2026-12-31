/** Exercise a release window and an independent MCP client on a new local profile. */
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { copyFile, mkdir, mkdtemp } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { setTimeout as delay } from 'node:timers/promises'

const binary = resolve('target', 'release', process.platform === 'win32' ? 'etch.exe' : 'etch')
const profile = await mkdtemp(resolve('target', 'measure-'))
console.error('Temporary profile', profile)
if (process.argv[2]) {
  await mkdir(join(profile, 'fonts'))
  await copyFile(process.argv[2], join(profile, 'fonts', 'benchmark.ttf'))
}
const env = { ...process.env }
delete env.ETCH_DATABASE_URL

const window = spawn(binary, ['--profile', profile, '--measure'], { env, stdio: ['ignore', 'inherit', 'inherit'] })
const closed = once(window, 'close')
const agent = spawn(binary, ['--profile', profile, 'mcp'], { env, stdio: ['pipe', 'pipe', 'inherit'] })
const stopped = once(agent, 'close')
const replies = createInterface({ input: agent.stdout })[Symbol.asyncIterator]()
let request = 0

function send(method, params, id) {
  agent.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n')
}

async function rpc(method, params) {
  send(method, params, ++request)
  const { done, value } = await replies.next()
  if (done) throw Error('MCP exited before replying')
  const { id, error, result } = JSON.parse(value)
  if (id !== request || error) throw Error(JSON.stringify({ id, error }))
  return result
}

async function call(name, args) {
  const { isError, content } = await rpc('tools/call', { name, arguments: args })
  if (isError) throw Error(content[0].text)
  return JSON.parse(content[0].text)
}

try {
  await rpc('initialize', { protocolVersion: '2025-11-25', capabilities: {}, clientInfo: { name: 'measure', version: '1' } })
  send('notifications/initialized', {})
  const deadline = Date.now() + 15000
  while (!(await call('list_documents', {})).documents.some(d => d.id === 'benchmark')) {
    if (Date.now() > deadline || window.exitCode !== null) throw Error('Window did not create the benchmark document')
    await delay(50)
  }
  const start = performance.now()
  console.log('revision,mcp_roundtrip_ms,reply_unix_ms')
  for (let base = 0; base < 236; base++) {
    await delay(Math.max(0, start + 1000 + base * 500 - performance.now()))
    if (window.exitCode !== null) throw Error('Window closed during measurement')
    const sign = base % 2 === 0 ? 1 : -1
    const before = performance.now()
    const { revision } = await call('apply_change', {
      document: 'benchmark', base, key: 'step-' + base, label: 'Measure',
      operations: [
        { op: 'move', id: 'b56-5', dx: sign * 8, dy: 0 },
        { op: 'move', id: 'b56-6', dx: 0, dy: sign * 4 },
      ],
    })
    if (revision !== base + 1) throw Error('Unexpected revision ' + revision)
    console.log([revision, (performance.now() - before).toFixed(2), Date.now()].join(','))
  }
} finally {
  agent.stdin.end()
  const [[client], [ui]] = await Promise.all([stopped, closed])
  if (client !== 0 || ui !== 0) throw Error('Etch exited unsuccessfully')
}
