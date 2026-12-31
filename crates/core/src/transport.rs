use std::{
    io::{self, Read, Write as IoWrite},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::Duration,
};

use serde::{Serialize, de::DeserializeOwned};

const MAX_PACKET: u32 = 32 * 1024 * 1024;
/// Maximum decoded message size, including the serialized result envelope.
pub const MAX_JSON: u32 = 128 * 1024 * 1024;
const COMPRESS_FROM: usize = 2 * 1024 * 1024;
const SESSION_TIMEOUT: Duration = Duration::from_secs(8);
const DOCUMENT_TIMEOUT: Duration = Duration::from_secs(32);

/// # Errors
/// Rejects large or compressed input before authentication.
pub fn read_hello(input: &mut impl Read) -> io::Result<Hello> {
    parse(&frame(input, 4096)?)
}

/// # Errors
/// A zero or oversized frame is rejected before allocating its payload.
pub fn read_packet<T: DeserializeOwned>(input: &mut impl Read) -> io::Result<T> {
    read_frame(input, MAX_PACKET)
}

fn read_frame<T: DeserializeOwned>(input: &mut impl Read, limit: u32) -> io::Result<T> {
    let bytes = frame(input, limit)?;
    if let [b'Z', header @ ..] = bytes.as_slice() {
        let (size, body) = header
            .split_first_chunk::<4>()
            .ok_or(io::ErrorKind::InvalidData)?;
        let expected = u32::from_be_bytes(*size);
        if !(1..=MAX_JSON).contains(&expected) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid uncompressed packet length",
            ));
        }
        let mut json = Vec::new();
        flate2::read::ZlibDecoder::new(body)
            .take(u64::from(expected) + 1)
            .read_to_end(&mut json)?;
        if json.len() != expected as usize {
            return Err(io::ErrorKind::InvalidData.into());
        }
        return parse(&json);
    }
    parse(&bytes)
}

fn frame(input: &mut impl Read, limit: u32) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let size = u32::from_be_bytes(length);
    if !(1..=limit).contains(&size) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid packet length",
        ));
    }
    let mut bytes = vec![0; size as usize];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid packet at {}:{}", e.line(), e.column()),
        )
    })
}

struct Buffer(Vec<u8>);

impl IoWrite for Buffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_JSON as usize - self.0.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "JSON exceeds 128 MiB",
            ));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Serialize one journal entry or message, stopping at the decoded size limit.
///
/// # Errors
/// Rejects invalid values and documents too large for a response.
pub fn bounded_json(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = Buffer(Vec::with_capacity(128));
    serde_json::to_writer(&mut bytes, value)?;
    Ok(bytes.0)
}

/// # Errors
/// Returns an error before writing the header if the request is too large.
pub fn write_packet(output: &mut impl IoWrite, message: &impl Serialize) -> io::Result<()> {
    write_frame(output, bounded_json(message)?, MAX_PACKET)
}

/// A state built by many requests can exceed the wire limit for one request.
/// Compression never increases the size of the transmitted response.
///
/// # Errors
/// Returns serialization and connection errors. Oversized legacy responses are
/// reported to the requesting client before any part of their frame is written.
pub fn write_reply(output: &mut impl IoWrite, reply: &Result<Reply, String>) -> io::Result<()> {
    let bytes = match bounded_json(reply) {
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
            bounded_json(&Err::<Reply, _>(e.to_string()))?
        }
        result => result?,
    };
    write_frame(output, bytes, MAX_JSON)
}

fn write_frame(output: &mut impl IoWrite, mut bytes: Vec<u8>, limit: u32) -> io::Result<()> {
    if bytes.len() >= COMPRESS_FROM {
        let mut output = vec![b'Z'];
        let length = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        output.extend(length.to_be_bytes());
        let mut encoder = flate2::write::ZlibEncoder::new(output, flate2::Compression::fast());
        encoder.write_all(&bytes)?;
        let compressed = encoder.finish()?;
        if compressed.len() < bytes.len() {
            bytes = compressed;
        }
    }
    let size = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    if size > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "packet too large",
        ));
    }
    output.write_all(&size.to_be_bytes())?;
    output.write_all(&bytes)?;
    output.flush()
}

use crate::protocol::{
    Actor, Hello, ProjectLocation, Receipt, Reply, Request, Snapshot, Summary, VERSION, Write,
};
use std::sync::Arc;

/// # Errors
/// A server from another profile or protocol version cannot create a session.
pub fn connect(port: u16, actor: Actor, capability: &str) -> Result<TcpStream, String> {
    let (stream, identity) = handshake(port, capability, None)?;
    if identity != actor {
        return Err("wrong session role".into());
    }
    Ok(stream)
}

/// Establish a guest connection over a loopback port, normally forwarded by SSH.
///
/// # Errors
/// Rejects an invalid or revoked invitation, role or unsupported protocol.
pub fn guest(port: u16, id: &str, capability: &str, ceiling: Actor) -> Result<TcpStream, String> {
    let (stream, role) = handshake(port, capability, Some((id.into(), ceiling)))?;
    if (role.can_edit() && !ceiling.can_edit()) || (role.can_comment() && !ceiling.can_comment()) {
        return Err("server exceeded requested access".into());
    }
    Ok(stream)
}

fn handshake(
    port: u16,
    capability: &str,
    guest: Option<(String, Actor)>,
) -> Result<(TcpStream, Actor), String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(2)).map_err(|e| e.to_string())?;
    let timeout = Some(SESSION_TIMEOUT);
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(timeout)
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(timeout)
        .map_err(|e| e.to_string())?;
    write_packet(
        &mut stream,
        &Hello {
            version: VERSION,
            capability: capability.into(),
            guest,
        },
    )
    .map_err(|e| e.to_string())?;
    let identity =
        read_packet::<Result<Actor, String>>(&mut stream).map_err(|e| e.to_string())??;
    Ok((stream, identity))
}

pub struct Client {
    stream: Option<TcpStream>,
    reconnect: Arc<dyn Fn() -> Result<TcpStream, String> + Send + Sync>,
    reconnected: bool,
}

impl Client {
    /// # Errors
    /// The profile must be reachable and accept the supplied session.
    pub fn open(
        connector: impl Fn() -> Result<TcpStream, String> + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Ok(Self {
            stream: Some(connector()?),
            reconnect: Arc::new(connector),
            reconnected: false,
        })
    }

    /// Opens an independent session for listening without blocking writes.
    ///
    /// # Errors
    /// Returns startup or authentication errors from the same profile.
    pub fn fork(&self) -> Result<Self, String> {
        Ok(Self {
            stream: Some((self.reconnect)()?),
            reconnect: Arc::clone(&self.reconnect),
            reconnected: false,
        })
    }

    fn replacement(&mut self) -> Result<TcpStream, String> {
        let stream = (self.reconnect)()?;
        self.reconnected = true;
        Ok(stream)
    }

    /// Connection-local state such as the active selection must be registered again.
    pub const fn take_session_change(&mut self) -> bool {
        std::mem::replace(&mut self.reconnected, false)
    }

    fn exchange(
        &mut self,
        mut stream: TcpStream,
        request: &Request,
    ) -> io::Result<Result<Reply, String>> {
        if let Err(error) = write_packet(&mut stream, request) {
            if error.kind() == io::ErrorKind::InvalidInput {
                // Size checks run before the first byte of a frame is sent.
                self.stream = Some(stream);
            }
            return Err(error);
        }
        // A full snapshot can take longer to encode than an ordinary message.
        // Keep custom connection timeouts and restore normal polling promptly.
        let document = matches!(
            request,
            Request::Read { .. } | Request::Version { .. } | Request::Write(_) | Request::Check(_)
        ) && stream.read_timeout()? == Some(SESSION_TIMEOUT);
        if document {
            stream.set_read_timeout(Some(DOCUMENT_TIMEOUT))?;
        }
        let response = read_frame(&mut stream, MAX_JSON)?;
        if document {
            stream.set_read_timeout(Some(SESSION_TIMEOUT))?;
        }
        // Only a complete response leaves this session on a known frame boundary.
        // A late receipt on a timed-out socket must never confirm a later edit.
        self.stream = Some(stream);
        Ok(response)
    }

    /// # Errors
    /// A disconnected write is looked up, never sent a second time.
    pub fn request(&mut self, request: Request) -> Result<Reply, String> {
        let stream = self.stream.take().map_or_else(|| self.replacement(), Ok)?;
        let error = match self.exchange(stream, &request) {
            Ok(reply) => return reply,
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                return Err(error.to_string());
            }
            Err(error) => error,
        };
        let (lookup, context) = match request {
            Request::Write(write) => (Request::Check(write), "write outcome unknown"),
            Request::Manage(_) | Request::ManageAt { .. } => {
                return Err(format!("management outcome unknown: {error}"));
            }
            other => (other, "connection lost"),
        };
        let stream = self
            .replacement()
            .map_err(|why| format!("{context}: {error} ({why})"))?;
        self.exchange(stream, &lookup)
            .map_err(|why| format!("{context}: {why}"))?
    }

    /// # Errors
    /// Returns the server's rejection or a transport error with an unknown outcome.
    pub fn write(&mut self, write: Write) -> Result<Receipt, String> {
        match self.request(Request::Write(write))? {
            Reply::Committed(receipt) => Ok(receipt),
            Reply::NotFound => Err("write outcome unknown: no saved receipt yet".into()),
            _ => Err("unexpected write response".into()),
        }
    }

    /// # Errors
    /// Fails if the service cannot list documents.
    pub fn list(&mut self) -> Result<Vec<Summary>, String> {
        match self.request(Request::List)? {
            Reply::Catalog(items) => Ok(items),
            _ => Err("unexpected catalog response".into()),
        }
    }

    /// Returns only projects where this session can create a document.
    ///
    /// # Errors
    /// Fails if the service cannot list destinations for the current session.
    pub fn projects(&mut self) -> Result<std::collections::BTreeMap<String, String>, String> {
        match self.request(Request::Projects)? {
            Reply::Projects(projects) => Ok(projects),
            _ => Err("unexpected projects response".into()),
        }
    }

    /// # Errors
    /// Returns an access error if membership has been revoked.
    pub fn identity(&mut self) -> Result<crate::team::Identity, String> {
        match self.request(Request::Identity)? {
            Reply::Identity(access) => Ok(access),
            _ => Err("invalid session identity".into()),
        }
    }

    /// # Errors
    /// Fails if the document has been removed or cannot be read.
    pub fn read(&mut self, id: &str) -> Result<Arc<Snapshot>, String> {
        self.read_with_location(id).map(|(snapshot, _)| snapshot)
    }

    /// # Errors
    /// Fails if this session cannot read the requested document.
    pub fn read_with_location(
        &mut self,
        id: &str,
    ) -> Result<(Arc<Snapshot>, ProjectLocation), String> {
        match self.request(Request::Read {
            document: id.into(),
            after: None,
        })? {
            Reply::Snapshot(state, location) if state.document.id == id => Ok((state, location)),
            _ => Err("unexpected document response".into()),
        }
    }

    /// # Errors
    /// If a missing range cannot be recovered, the previous state remains valid.
    pub fn sync(&mut self, state: &mut Arc<Snapshot>) -> Result<bool, String> {
        self.sync_with_location(state).map(|(changed, _)| changed)
    }

    /// Returns the current location even when no document events were committed.
    ///
    /// # Errors
    /// If a missing range cannot be recovered, the previous state remains valid.
    pub fn sync_with_location(
        &mut self,
        state: &mut Arc<Snapshot>,
    ) -> Result<(bool, ProjectLocation), String> {
        let id = state.document.id.clone();
        let reply = self.request(Request::Read {
            document: id.clone(),
            after: Some(state.sequence),
        })?;
        let (next, location) = match reply {
            Reply::Updates(events, location) if events.is_empty() => return Ok((false, location)),
            Reply::Updates(events, location) => {
                let mut next = state.as_ref().clone();
                if events.iter().try_for_each(|e| next.receive(e)).is_err() {
                    self.read_with_location(&id)?
                } else {
                    (Arc::new(next), location)
                }
            }
            Reply::Snapshot(next, location) if next.document.id == id => (next, location),
            _ => return Err("unexpected sync response".into()),
        };
        *state = next;
        Ok((true, location))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_frames_allow_a_larger_wire_budget_even_after_compression() {
        let value = "Линия".repeat(250_000);
        let response = Err::<Reply, _>(value.clone());
        let mut bytes = Vec::new();
        let smaller = 256;
        let error = write_frame(&mut bytes, bounded_json(&response).expect("JSON"), smaller)
            .expect_err("request limit");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(bytes.len(), 0);
        write_reply(&mut bytes, &response).expect("response");
        assert_eq!(bytes[4], b'Z');
        let read = |limit| read_frame::<Result<Reply, String>>(&mut bytes.as_slice(), limit);
        assert!(matches!(read(smaller), Err(e) if e.kind() == io::ErrorKind::InvalidData));
        assert!(matches!(read(MAX_JSON), Ok(Err(message)) if message == value));
    }

    #[test]
    fn large_design_packets_round_trip_but_cannot_be_submitted_as_a_greeting() {
        let design = "Кривая".repeat(220_000);
        let mut bytes = Vec::new();
        write_packet(&mut bytes, &design).expect("large design");
        assert!(bytes.len() < design.len() / 4);
        assert_eq!(
            read_packet::<String>(&mut bytes.as_slice()).expect("unpack"),
            design
        );
        assert!(read_hello(&mut bytes.as_slice()).is_err());
        let greeting = 4097_u32.to_be_bytes();
        assert!(
            matches!(read_hello(&mut greeting.as_slice()),Err(e) if e.kind()==io::ErrorKind::InvalidData)
        );
        bytes.truncate(bytes.len() / 2);
        let length = u32::try_from(bytes.len() - 4).expect("size").to_be_bytes();
        bytes[..4].copy_from_slice(&length);
        assert!(read_packet::<String>(&mut bytes.as_slice()).is_err());
    }

    #[test]
    fn a_lost_management_response_never_repeats_a_confirmation() {
        use crate::team::{Management, Team};
        use std::{
            net::TcpListener,
            sync::atomic::{AtomicUsize, Ordering},
            thread,
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let address = listener.local_addr().expect("address");
        let attempts = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&attempts);
        let mut client = Client::open(move || {
            if count.fetch_add(1, Ordering::SeqCst) != 0 {
                return Err("unexpected reconnect".into());
            }
            TcpStream::connect(address).map_err(|error| error.to_string())
        })
        .expect("connection");
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let request = read_packet::<Request>(&mut stream).expect("request");
            assert!(matches!(
                request,
                Request::ManageAt {
                    operation: Management::Revoke { .. },
                    ..
                }
            ));
        });
        let result = client.request(Request::ManageAt {
            before: Arc::new(Team::default()),
            operation: Management::Revoke { id: "guest".into() },
        });
        worker.join().expect("service");
        assert!(matches!(result,Err(error) if error.contains("management outcome unknown")));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_late_receipt_cannot_acknowledge_the_next_edit_after_reconnect_fails() {
        use crate::protocol::Action;
        use std::{
            net::TcpListener,
            sync::atomic::{AtomicUsize, Ordering},
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let address = listener.local_addr().expect("address");
        let attempts = AtomicUsize::new(0);
        let mut client = Client::open(move || {
            if attempts.fetch_add(1, Ordering::SeqCst) != 0 {
                return Err("host unavailable".into());
            }
            let stream = TcpStream::connect(address).map_err(|error| error.to_string())?;
            stream
                .set_read_timeout(Some(Duration::from_millis(100)))
                .expect("timeout");
            Ok(stream)
        })
        .expect("connection");
        let (mut service, _) = listener.accept().expect("client");
        service
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let edit = |key: &str, revision| Write {
            document: "doc".into(),
            key: key.into(),
            action: Action::Undo { base: 2, revision },
        };
        let first = edit("first", 1);
        let error = client.write(first.clone()).expect_err("receipt timed out");
        assert!(error.contains("write outcome unknown") && error.contains("host unavailable"));
        assert!(
            matches!(read_packet::<Request>(&mut service), Ok(Request::Write(write)) if write == first)
        );
        let delayed = Ok(Reply::Committed(Receipt {
            document: "doc".into(),
            sequence: 4,
            revision: 3,
            thread: None,
        }));
        if let Err(error) = write_reply(&mut service, &delayed) {
            assert!(matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
            ));
        }
        let error = client
            .write(edit("second", 2))
            .expect_err("a late receipt is not a second commit");
        assert!(error.contains("host unavailable"));
    }

    #[test]
    fn lost_write_response_reconnects_and_checks_the_same_key_without_resubmitting() {
        use crate::protocol::{Action, Actor};
        use std::{net::TcpListener, thread};
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let port = listener.local_addr().expect("address").port();
        let write = Write {
            document: "doc".into(),
            key: "once".into(),
            action: Action::Undo {
                base: 2,
                revision: 1,
            },
        };
        let sent = write.clone();
        let worker = thread::spawn(move || {
            for attempt in 0..2 {
                let (mut client, _) = listener.accept().expect("connect");
                let hello = read_packet::<Hello>(&mut client).expect("greeting");
                assert_eq!(hello.version, VERSION);
                write_packet(&mut client, &Ok::<_, String>(Actor::Agent)).expect("accept");
                let request = read_packet::<Request>(&mut client).expect("request");
                if attempt == 0 {
                    assert!(matches!(request,Request::Write(body) if body==sent));
                } else {
                    assert!(matches!(request,Request::Check(body) if body==sent));
                    write_packet(
                        &mut client,
                        &Ok::<_, String>(Reply::Committed(Receipt {
                            document: "doc".into(),
                            sequence: 5,
                            revision: 3,
                            thread: None,
                        })),
                    )
                    .expect("receipt");
                }
            }
        });
        let mut client = Client::open(move || connect(port, Actor::Agent, "test")).expect("client");
        assert_eq!(client.write(write).expect("recovered").revision, 3);
        worker.join().expect("server");
    }

    #[test]
    fn rejects_truncated_malformed_and_oversized_packets_before_deserialization() {
        for input in [
            vec![0, 0, 0, 4, b'1'],
            vec![0, 0, 0, 1, b'?'],
            vec![0, 0, 0, 0],
        ] {
            let error = read_packet::<u32>(&mut &input[..]).expect_err("invalid");
            assert!(matches!(
                error.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
            ));
        }
        let huge = u32::MAX.to_be_bytes();
        assert_eq!(
            read_packet::<u32>(&mut &huge[..])
                .expect_err("limit")
                .kind(),
            io::ErrorKind::InvalidData
        );
        let mut bytes = Vec::new();
        write_packet(&mut bytes, &"Привет").expect("write packet");
        assert_eq!(
            read_packet::<String>(&mut bytes.as_slice()).expect("read packet"),
            "Привет"
        );
    }
}
