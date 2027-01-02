use etch_client::Client;
mod checkpoints;
mod recovery;

use crate::{
    Server,
    team::{Session, digest},
};
use etch_core::{
    document::new_id,
    protocol::{Actor, Hello, Reply, Request, VERSION},
    transport::{self, read_packet, write_packet},
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, ErrorKind},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(20);
const STARTUP: Duration = Duration::from_secs(12);
const RECOVERY: Duration = Duration::from_secs(60);
const SWEEP: Duration = Duration::from_secs(1);
const IDLE_CHECKPOINT: Duration = Duration::from_millis(500);

#[derive(Serialize, Deserialize)]
struct Endpoint {
    persistent: bool,
    version: u16,
    port: u16,
    database: Option<Destination>,
    sessions: Vec<(Actor, String)>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Destination {
    user: Option<String>,
    database: Option<String>,
    hosts: Vec<String>,
    addresses: Vec<std::net::IpAddr>,
    ports: Vec<u16>,
    options: Option<String>,
}

impl Destination {
    fn parse(url: &str) -> Result<Self, String> {
        let config = url
            .parse::<postgres::Config>()
            .map_err(|_| "invalid ETCH_DATABASE_URL")?;
        Ok(Self {
            user: config.get_user().map(str::to_owned),
            database: config.get_dbname().map(str::to_owned),
            hosts: config
                .get_hosts()
                .iter()
                .map(|host| format!("{host:?}"))
                .collect(),
            addresses: config.get_hostaddrs().to_vec(),
            ports: config.get_ports().to_vec(),
            options: config.get_options().map(str::to_owned),
        })
    }
}

impl Endpoint {
    fn new(port: u16, postgres: Option<&str>) -> Result<Self, String> {
        let sessions = [
            Actor::Designer,
            Actor::Agent,
            Actor::Commenter,
            Actor::Viewer,
            Actor::Spectator,
        ]
        .into_iter()
        .map(|a| (a, new_id()))
        .collect();
        Ok(Self {
            persistent: false,
            version: VERSION,
            port,
            database: postgres.map(Destination::parse).transpose()?,
            sessions,
        })
    }

    fn matches(&self, url: Option<&str>) -> Result<bool, String> {
        Ok(self.database == url.map(Destination::parse).transpose()?)
    }

    fn authenticate(&self, hello: Hello) -> Result<Session, String> {
        if hello.version != VERSION {
            return Err(format!("incompatible protocol version, expected {VERSION}"));
        }
        if let Some((id, ceiling)) = hello.guest {
            if !self.persistent {
                return Err("guest access requires a team host".into());
            }
            return Ok(Session::Guest {
                id,
                ceiling,
                verifier: digest(&hello.capability),
            });
        }
        self.sessions
            .iter()
            .find(|(_, key)| {
                constant_time_eq::constant_time_eq(key.as_bytes(), hello.capability.as_bytes())
            })
            .map(|(actor, _)| Session::Local(*actor))
            .ok_or_else(|| "invalid session".to_owned())
    }
}

fn io_error(error: impl std::fmt::Display) -> String {
    format!("local service: {error}")
}

fn private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn try_lock(file: &File) -> Result<bool, String> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(e)) => Err(io_error(e)),
    }
}

/// # Errors
/// Returns a startup, protocol or permission error if this profile cannot be opened.
pub fn connect(profile: PathBuf, actor: Actor) -> Result<Client, String> {
    fs::create_dir_all(&profile).map_err(io_error)?;
    if let Some(invitation) = crate::invitation::configured(&profile)? {
        return Client::open(move || invitation.attach(actor));
    }
    Client::open(move || attach(&profile, actor))
}

pub fn host_port(profile: &Path) -> Result<u16, String> {
    let bytes = fs::read(profile.join("service.json")).map_err(io_error)?;
    let endpoint: Endpoint = serde_json::from_slice(&bytes).map_err(|_| "invalid Etch host")?;
    if !endpoint.persistent {
        return Err("start a persistent team host before inviting guests".into());
    }
    Ok(endpoint.port)
}

fn attach(profile: &Path, actor: Actor) -> Result<TcpStream, String> {
    attach_for(profile, actor, STARTUP, RECOVERY)
}

fn clear_endpoint(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_error(e)),
    }
}

fn check_child(child: &mut Child) -> Result<(), String> {
    if let Some(status) = child.try_wait().map_err(io_error)? {
        return Err(format!("Etch service stopped during startup ({status})"));
    }
    Ok(())
}

// Keep the gate only until one process owns service.lock. Loading the journal
// and authenticating a client must not serialize all other clients behind it.
fn launch_service(profile: &Path, lock: &File, launch: Duration) -> Result<Option<Child>, String> {
    let start = Instant::now();
    let gate = private_file(&profile.join("launch.lock")).map_err(io_error)?;
    while !try_lock(&gate)? {
        if start.elapsed() > launch {
            return Err("timed out waiting for Etch launcher".into());
        }
        thread::sleep(POLL);
    }
    if !try_lock(lock)? {
        return Ok(None);
    }
    // A previous process may have crashed after publishing an old address.
    // Remove it while we know the profile has no live owner.
    clear_endpoint(&profile.join("service.json"))?;
    lock.unlock().map_err(io_error)?;
    let mut cmd = Command::new(env::current_exe().map_err(io_error)?);
    cmd.arg("--profile")
        .arg(profile)
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(io_error)?;
    loop {
        thread::sleep(POLL);
        check_child(&mut child)?;
        if !try_lock(lock)? {
            return Ok(Some(child));
        }
        lock.unlock().map_err(io_error)?;
        if start.elapsed() >= launch {
            return Err("timed out waiting for Etch launcher".into());
        }
    }
}

fn attach_for(
    profile: &Path,
    actor: Actor,
    launch: Duration,
    recovery: Duration,
) -> Result<TcpStream, String> {
    let lock = private_file(&profile.join("service.lock")).map_err(io_error)?;
    let mut process = launch_service(profile, &lock, launch)?;
    let start = Instant::now();
    let mut failure = "service not ready".to_owned();
    loop {
        if start.elapsed() >= recovery {
            return Err(format!("timed out waiting for Etch recovery: {failure}"));
        }
        if let Some(child) = process.as_mut() {
            check_child(child)?;
        } else if try_lock(&lock)? {
            // An existing owner can finish its idle shutdown just as we arrive.
            lock.unlock().map_err(io_error)?;
            process = launch_service(
                profile,
                &lock,
                launch.min(recovery.saturating_sub(start.elapsed())),
            )?;
            continue;
        }
        if let Ok(bytes) = fs::read(profile.join("service.json"))
            && let Ok(endpoint) = serde_json::from_slice::<Endpoint>(&bytes)
        {
            if endpoint.version != VERSION {
                return Err(format!(
                    "incompatible Etch service {}, client {VERSION}",
                    endpoint.version
                ));
            }
            let url = match env::var("ETCH_DATABASE_URL") {
                Ok(url) => Some(url),
                Err(env::VarError::NotPresent) => None,
                Err(env::VarError::NotUnicode(_)) => return Err("invalid ETCH_DATABASE_URL".into()),
            };
            if !endpoint.matches(url.as_deref())? {
                return Err("this profile is connected to another database".into());
            }
            let (_, key) = endpoint
                .sessions
                .iter()
                .find(|(role, _)| *role == actor)
                .ok_or("session not available")?;
            match transport::connect(endpoint.port, actor, key) {
                Ok(stream) => {
                    if let Some(mut child) = process {
                        thread::spawn(move || {
                            if let Err(error) = child.wait() {
                                eprintln!("Etch service: {error}");
                            }
                        });
                    }
                    return Ok(stream);
                }
                Err(error) => failure = error,
            }
        }
        thread::sleep(POLL);
    }
}

/// # Errors
/// Returns a startup error if the profile is already owned or its journal cannot be opened.
pub fn serve(profile: &Path, postgres: Option<&str>) -> Result<(), String> {
    start(profile, postgres, None, |_| Ok(()))
}

/// Run a persistent, loopback-only server for local connections and forwarded ports.
///
/// # Errors
/// Rejects guest profiles, unavailable ports and inaccessible storage.
pub fn host(profile: &Path, postgres: Option<&str>, port: u16) -> Result<(), String> {
    start(profile, postgres, Some(port), |_| Ok(()))
}

pub fn start(
    profile: &Path,
    postgres: Option<&str>,
    port: Option<u16>,
    ready: impl FnOnce(Arc<Shared>) -> Result<(), String>,
) -> Result<(), String> {
    let _lock = exclusive(profile)?;
    let path = profile.join("service.json");
    clear_endpoint(&path)?;
    let backend = Server::open(profile, postgres)?;
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, port.unwrap_or_default())).map_err(io_error)?;
    listener.set_nonblocking(true).map_err(io_error)?;
    let mut address = Endpoint::new(listener.local_addr().map_err(io_error)?.port(), postgres)?;
    address.persistent = port.is_some();
    let endpoint = Arc::new(address);
    let file = private_file(&path).map_err(io_error)?;
    serde_json::to_writer(&file, endpoint.as_ref()).map_err(|e| e.to_string())?;
    drop(file);
    let state = Arc::new(Mutex::new(backend));
    let (checkpoints, worker) = checkpoints::start(Arc::clone(&state));
    let server = Arc::new(Shared {
        state,
        checkpoints,
        changed: Condvar::new(),
        reconnect: postgres.map(|url| (profile.to_owned(), url.to_owned())),
        reader: recovery::reader(profile, postgres, endpoint.database.as_ref()),
        replies: transport::LocalReplies::default(),
    });
    ready(Arc::clone(&server))?;
    let result = accept(&listener, &endpoint, &server);
    drop(server);
    // При штатном выходе все сеансы закрыты, канал освобождён.
    if result.is_ok() && worker.is_some_and(|task| task.join().is_err()) {
        eprintln!("Etch: не удалось завершить подготовку снимка");
    }
    clear_endpoint(&path)?;
    result
}

pub fn exclusive(profile: &Path) -> Result<File, String> {
    fs::create_dir_all(profile).map_err(io_error)?;
    if crate::invitation::configured(profile)?.is_some() {
        return Err("cannot host a guest profile".into());
    }
    let lock = private_file(&profile.join("service.lock")).map_err(io_error)?;
    if !try_lock(&lock)? {
        return Err("Etch profile is already in use".into());
    }
    Ok(lock)
}

pub struct Shared {
    state: Arc<Mutex<Server>>,
    checkpoints: Option<checkpoints::Sender>,
    changed: Condvar,
    reader: Option<recovery::Reader>,
    reconnect: Option<(std::path::PathBuf, String)>,
    replies: transport::LocalReplies,
}

fn next_session() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Connection {
    server: Arc<Shared>,
    id: u64,
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Ok(mut state) = self.server.state.lock() {
            state.disconnect(self.id);
        }
    }
}

impl Shared {
    pub(super) fn account<T>(
        &self,
        f: impl FnOnce(&mut Server) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut state = self.lock()?;
        f(&mut state)
    }

    pub(super) fn client(self: &Arc<Self>, ticket: Session) -> Result<Client, String> {
        let server = Arc::clone(self);
        Client::in_process(move || {
            let access = ticket.clone();
            let connection = Connection {
                server: Arc::clone(&server),
                id: next_session(),
            };
            Ok(move |request| connection.server.handle(&access, connection.id, request))
        })
    }

    fn handle(&self, access: &Session, session: u64, request: Request) -> Result<Reply, String> {
        let mut state = self.ready(access, &request)?;
        if let Request::Watch { observed } = request {
            // A wait releases the sequencer. An already committed write wakes a late subscriber too.
            let (current, _) = self
                .changed
                .wait_timeout_while(state, Duration::from_secs(1), |s| s.cursor == observed)
                .map_err(|_| "service unavailable")?;
            state = current;
        }
        let previous = state.cursor;
        state.verify_session(access)?;
        let actor = if let Session::Application(key) = access {
            if matches!(request, Request::List | Request::Projects) {
                let mut documents = Vec::new();
                let mut projects = std::collections::BTreeMap::new();
                for user in state.registry.accounts.memberships(key)? {
                    if matches!(request, Request::List) {
                        if let Reply::Catalog(items) = state.handle(user, session, Request::List)? {
                            documents.extend(items);
                        }
                    } else {
                        projects.extend(state.registry.projects(&user));
                    }
                }
                return Ok(if matches!(request, Request::List) {
                    Reply::Catalog(documents)
                } else {
                    Reply::Projects(projects)
                });
            }
            state.registry.accounts.application(key, Some(&request))?
        } else {
            state.registry.identity(access)?
        };
        let result = state.handle(actor, session, request);
        let advanced = previous != state.cursor;
        if advanced
            && let (Some(jobs), Ok(Reply::Committed(receipt))) = (&self.checkpoints, &result)
            && let Some(snapshot) = state.checkpoint_candidate(&receipt.document)
        {
            // Если поток занят, очередная запись повторит попытку либо создаст обязательный снимок.
            let _skipped = jobs.try_send(snapshot);
        }
        drop(state);
        if advanced {
            self.changed.notify_all();
        }
        result
    }
}

fn accept(
    listener: &TcpListener,
    endpoint: &Arc<Endpoint>,
    server: &Arc<Shared>,
) -> Result<(), String> {
    let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
    let mut idle = Instant::now();
    let mut swept = idle;
    let mut checked = idle;
    let mut started = false;
    loop {
        if endpoint.persistent
            && swept.elapsed() >= SWEEP
            && let Ok(mut state) = server.state.try_lock()
        {
            let expired = state.take_idle(Instant::now());
            drop(state);
            // Releasing a large layer tree must not hold up reads and writes.
            drop(expired);
            swept = Instant::now();
        }
        workers.retain(|worker| !worker.is_finished());
        if !workers.is_empty() {
            idle = Instant::now();
        }
        let (mut stream, _) = match listener.accept() {
            Ok(connection) => connection,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                let grace = if started {
                    Duration::from_secs(2)
                } else {
                    STARTUP
                };
                if !endpoint.persistent && workers.is_empty() && idle.elapsed() > grace {
                    return Ok(());
                }
                // Пока никто не подключён, используем паузу перед автоостановкой без задержки входа.
                if workers.is_empty()
                    && started
                    && idle.elapsed() >= IDLE_CHECKPOINT
                    && idle.elapsed() < grace
                    && checked.elapsed() >= IDLE_CHECKPOINT
                    && let Some(jobs) = &server.checkpoints
                {
                    checked = Instant::now();
                    if let Ok(state) = server.state.try_lock()
                        && let Some(snapshot) = state.idle_checkpoint()
                    {
                        let _skipped = jobs.try_send(snapshot);
                    }
                }
                thread::sleep(POLL);
                continue;
            }
            Err(e) => return Err(io_error(e)),
        };
        if workers.len() >= 64 {
            continue;
        }
        started = true;
        let session = next_session();
        let endpoint = Arc::clone(endpoint);
        let connection = Connection {
            server: Arc::clone(server),
            id: session,
        };
        workers.push(thread::spawn(move || {
            if let Err(error) =
                service_session(&mut stream, &endpoint, &connection.server, connection.id)
                && !matches!(
                    error.kind(),
                    ErrorKind::UnexpectedEof
                        | ErrorKind::ConnectionReset
                        | ErrorKind::BrokenPipe
                        | ErrorKind::ConnectionAborted
                )
            {
                eprintln!("Etch session: {error}");
            }
        }));
    }
}

fn service_session(
    stream: &mut TcpStream,
    endpoint: &Endpoint,
    server: &Shared,
    session: u64,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(8)))?;
    let hello = transport::read_hello(stream)?;
    let access = endpoint.authenticate(hello);
    let role = access.as_ref().map_err(Clone::clone).and_then(|ticket| {
        let state = server.state.lock().map_err(|_| "service unavailable")?;
        state.registry.identity(ticket).map(|who| who.role)
    });
    write_packet(stream, &role)?;
    let (Ok(access), Ok(_)) = (access, role) else {
        return Ok(());
    };
    stream.set_read_timeout(None)?;
    loop {
        let request = read_packet(stream)?;
        let reply = server.handle(&access, session, request);
        if endpoint.persistent {
            transport::write_reply(stream, &reply)?;
        } else {
            server.replies.write(stream, &reply)?;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_clients_can_wait_for_a_manual_owners_recovery_without_holding_the_launch_gate() {
        use std::sync::{Barrier, mpsc};
        let profile = tempfile::tempdir().expect("profile");
        let path = profile.path();
        let _owner = exclusive(path).expect("manual server loading its database");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("local server");
        listener.set_nonblocking(true).expect("nonblocking");
        let endpoint =
            Endpoint::new(listener.local_addr().expect("binding").port(), None).expect("endpoint");
        let ready = Barrier::new(3);
        let (tx, rx) = mpsc::channel();
        thread::scope(|scope| {
            for _ in 0..2 {
                let ready = &ready;
                let tx = tx.clone();
                scope.spawn(move || {
                    ready.wait();
                    let stream = attach_for(
                        path,
                        Actor::Designer,
                        Duration::from_millis(150),
                        Duration::from_secs(5),
                    );
                    tx.send(stream).expect("test receiver");
                });
            }
            ready.wait();
            assert!(
                matches!(
                    rx.recv_timeout(Duration::from_millis(350)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ),
                "a database under active recovery is not a failed launch"
            );
            let gate = private_file(&path.join("launch.lock")).expect("launch gate");
            assert!(
                try_lock(&gate).expect("gate status"),
                "waiting for recovery must not monopolize launch.lock"
            );
            fs::write(
                path.join("service.json"),
                serde_json::to_vec(&endpoint).expect("configuration"),
            )
            .expect("ready");
            let until = Instant::now() + Duration::from_secs(3);
            for _ in 0..2 {
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            assert!(Instant::now() < until, "missing client handshake");
                            thread::sleep(POLL);
                        }
                        Err(e) => panic!("accept: {e}"),
                    }
                };
                stream.set_nonblocking(false).expect("blocking session");
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .expect("timeout");
                let hello = transport::read_hello(&mut stream).expect("hello");
                assert!(matches!(
                    endpoint.authenticate(hello),
                    Ok(Session::Local(Actor::Designer))
                ));
                write_packet(&mut stream, &Ok::<_, String>(Actor::Designer)).expect("role");
            }
            for _ in 0..2 {
                let stream = rx
                    .recv_timeout(Duration::from_secs(1))
                    .expect("finished")
                    .expect("connected");
                assert_eq!(
                    stream.peer_addr().expect("server"),
                    listener.local_addr().expect("address")
                );
            }
        });
    }

    #[test]
    fn a_stalled_owner_and_a_stalled_launcher_report_distinct_bounded_failures() {
        let profile = tempfile::tempdir().expect("profile");
        let path = profile.path();
        let _owner = exclusive(path).expect("server");
        let gate = private_file(&path.join("launch.lock")).expect("launch gate");
        let short = Duration::from_millis(80);
        let long = Duration::from_secs(2);
        assert!(try_lock(&gate).expect("gate"));
        let error = attach_for(path, Actor::Designer, short, long).expect_err("stuck launcher");
        assert!(error.contains("Etch launcher"), "{error}");
        drop(gate);
        let error = attach_for(path, Actor::Designer, long, short).expect_err("stuck server");
        assert!(error.contains("Etch recovery"), "{error}");
    }

    #[test]
    fn older_clients_cannot_begin_a_session_with_larger_responses() {
        let endpoint = Endpoint::new(50001, None).expect("local endpoint");
        for version in [8, 9, 10, 11] {
            let hello = Hello {
                version,
                capability: endpoint.sessions[0].1.clone(),
                guest: None,
            };
            assert!(matches!(
                endpoint.authenticate(hello),
                Err(message) if message.contains("incompatible protocol version")
            ));
        }
    }

    #[test]
    fn connecting_to_an_existing_profile_checks_the_postgres_destination_without_writing_credentials()
     {
        let endpoint = Endpoint::new(50001, Some("postgresql://dev:sensitive@127.0.0.1:5532/art"))
            .expect("target");
        let file = serde_json::to_string(&endpoint).expect("profile");
        assert!(!file.contains("sensitive"));
        assert!(
            endpoint
                .matches(Some("postgresql://dev:updated@127.0.0.1:5532/art"))
                .expect("parse")
        );
        for changed in [
            None,
            Some("postgresql://dev@127.0.0.1:5532/another"),
            Some("postgresql://dev@127.0.0.1:5533/art"),
            Some("postgresql://other@127.0.0.1:5532/art"),
        ] {
            assert!(!endpoint.matches(changed).expect("mismatch"));
        }
    }
}
