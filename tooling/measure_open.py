"""Measure an existing local SQLite profile with the release binary and psutil."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import time

import psutil


BINARY = Path(__file__).resolve().parents[1] / "target" / "release" / (
    "etch.exe" if os.name == "nt" else "etch"
)


def launch(profile, args, stdin):
    env = os.environ.copy()
    env.pop("ETCH_DATABASE_URL", None)
    return subprocess.Popen(
        [BINARY, "--profile", profile, *args], env=env, stdin=stdin,
        stdout=subprocess.PIPE,
    )


def service_for(process):
    for child in process.children():
        if child.name() == BINARY.name and "serve" in child.cmdline():
            return child
    return None


def mib(value):
    return round(value / 2**20, 2)


def sample(profile, args, service=None):
    child = launch(profile, ["--measure-open", *args], subprocess.DEVNULL)
    process = psutil.Process(child.pid)
    window_peak = service_peak = 0
    deadline = time.monotonic() + 90
    with child:
        while child.poll() is None:
            try:
                service = service or service_for(process)
                if service:
                    service_peak = max(service_peak, service.memory_info().rss)
                memory = process.memory_info()
                window_peak = max(window_peak, memory.rss, getattr(memory, "peak_wset", 0))
            except psutil.NoSuchProcess:
                pass
            if time.monotonic() > deadline:
                child.terminate()
                raise TimeoutError("window did not exit")
            time.sleep(0.01)
        report = child.stdout.read().decode("utf-8")
    fields = {k: float(v) for k, v in re.findall(r"(\w+_ms)=([\d.]+)", report)}
    if child.returncode or not service or "next_ui_ms" not in fields:
        raise RuntimeError("no complete measurement or local service")
    fields.update(
        window_peak_mib=mib(window_peak), service_peak_mib=mib(service_peak),
        remaining_mib=mib(service.memory_info().rss),
    )
    return service, fields


def series(profile, args):
    if (profile / "service.json").exists() or (profile / "connection.json").exists():
        raise ValueError("use a stopped local profile")
    if not (profile / "etch.sqlite3").is_file():
        raise ValueError("use a profile with an existing benchmark or imported document")
    service, cold = sample(profile, args)
    print(json.dumps({"run": "cold", **cold}), flush=True)
    service.wait(timeout=20)

    # Keep one service running across all windows, then check it exits with MCP.
    agent = launch(profile, ["mcp"], subprocess.PIPE)
    try:
        rpc = {
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": {"name": "Etch timing", "version": "1"},
            },
        }
        agent.stdin.write((json.dumps(rpc) + "\n").encode())
        agent.stdin.flush()
        if "result" not in json.loads(agent.stdout.readline()):
            raise RuntimeError("MCP initialization failed")
        agent.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        agent.stdin.flush()
        service = service_for(psutil.Process(agent.pid))
        if not service:
            raise RuntimeError("MCP did not start a dedicated local service")
        for run in range(6):
            _, stats = sample(profile, args, service)
            print(json.dumps({"run": run, **stats}), flush=True)
    finally:
        agent.stdin.close()
        if agent.wait(timeout=20):
            raise RuntimeError("MCP did not finish normally")
        agent.stdout.close()
    service.wait(timeout=20)
    if (profile / "service.json").exists():
        raise RuntimeError("local service did not close the profile")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", type=Path)
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--benchmark", action="store_true")
    target.add_argument("--thread")
    target.add_argument("--document")
    parser.add_argument("--page")
    config = parser.parse_args()
    if config.page and not config.document:
        parser.error("--page requires --document")
    if config.benchmark:
        options = ["--document", "benchmark"]
    elif config.thread:
        options = ["--thread", config.thread]
    else:
        options = ["--document", config.document]
        if config.page:
            options += ["--page", config.page]
    series(config.profile.resolve(), options)
