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
        let json = decode_zlib(body, expected)?;
        if json.len() != expected as usize {
            return Err(io::ErrorKind::InvalidData.into());
        }
        return parse(&json);
    }
    parse(&bytes)
}

/// Распаковывает один полный поток zlib из журнала или сообщения с ограничением на размер JSON.
///
/// # Errors
/// Отклоняет незавершённый поток, лишние данные и результат больше допустимого размера.
pub fn decode_zlib(bytes: &[u8], limit: u32) -> io::Result<Vec<u8>> {
    use flate2::{Decompress, FlushDecompress, Status};
    const BLOCK_BYTES: usize = 16_384;

    let mut decoder = Decompress::new(true);
    let mut output = Vec::new();
    let mut chunk = [0; BLOCK_BYTES];
    loop {
        let start = usize::try_from(decoder.total_in()).map_err(io::Error::other)?;
        let status = decoder
            .decompress(&bytes[start..], &mut chunk, FlushDecompress::None)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let length = usize::try_from(decoder.total_out()).map_err(io::Error::other)?;
        if length > limit as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "compressed JSON exceeds limit",
            ));
        }
        let count = length - output.len();
        output.extend_from_slice(&chunk[..count]);
        if status == Status::StreamEnd {
            if decoder.total_in() != bytes.len() as u64 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "trailing compressed data",
                ));
            }
            return Ok(output);
        }
        // Неполная контрольная сумма может встретиться уже после выдачи всего JSON.
        if status == Status::BufError {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete compressed stream",
            ));
        }
    }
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
    encode_json(value, Vec::with_capacity(128))
}

fn encode_json(value: &impl Serialize, mut storage: Vec<u8>) -> io::Result<Vec<u8>> {
    storage.clear();
    let mut bytes = Buffer(storage);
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
    write_frame(output, serialize_reply(reply, Vec::new())?, MAX_JSON)
}

/// Локальные клиенты получают обычный JSON. В памяти остаётся одно последнее открытие.
#[derive(Default)]
pub struct LocalReplies(std::sync::Mutex<Option<Arc<Frame>>>);

struct Frame {
    snapshot: std::sync::Weak<Snapshot>,
    location: ProjectLocation,
    bytes: Vec<u8>,
}

impl LocalReplies {
    /// Отправляет уже разрешённый сервисом ответ. Видимость названия проекта зависит от участника.
    ///
    /// # Errors
    /// Ошибка сериализации, превышение лимита ответа или разрыв соединения.
    pub fn write(
        &self,
        output: &mut impl IoWrite,
        reply: &Result<Reply, String>,
    ) -> io::Result<()> {
        let Ok(Reply::Snapshot(snapshot, location)) = reply else {
            return write_payload(output, &serialize_reply(reply, Vec::new())?, MAX_JSON);
        };
        let owner = Arc::downgrade(snapshot);
        let mut slot = self
            .0
            .lock()
            .map_err(|_| io::Error::other("Кэш ответов недоступен"))?;
        if let Some(frame) = slot.as_ref()
            && frame.snapshot.ptr_eq(&owner)
            && &frame.location == location
        {
            let frame = Arc::clone(frame);
            drop(slot);
            return write_payload(output, &frame.bytes, MAX_JSON);
        }
        let previous = slot.take();
        drop(slot);
        // Параллельная отправка может ещё использовать предыдущий буфер. Не ждём её завершения.
        let bytes = previous
            .and_then(Arc::into_inner)
            .map_or_else(Vec::new, |frame| frame.bytes);
        let frame = Arc::new(Frame {
            snapshot: owner,
            location: location.clone(),
            bytes: serialize_reply(reply, bytes)?,
        });
        *self
            .0
            .lock()
            .map_err(|_| io::Error::other("Кэш ответов недоступен"))? = Some(Arc::clone(&frame));
        write_payload(output, &frame.bytes, MAX_JSON)
    }
}

fn serialize_reply(reply: &Result<Reply, String>, storage: Vec<u8>) -> io::Result<Vec<u8>> {
    match encode_json(reply, storage) {
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => {
            bounded_json(&Err::<Reply, _>(e.to_string()))
        }
        result => result,
    }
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
    write_payload(output, &bytes, limit)
}

fn write_payload(output: &mut impl IoWrite, bytes: &[u8], limit: u32) -> io::Result<()> {
    let size = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    if size > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "packet too large",
        ));
    }
    output.write_all(&size.to_be_bytes())?;
    output.write_all(bytes)?;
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
    validation: crate::document::ValidationCache,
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
            validation: crate::document::ValidationCache::default(),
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
            validation: crate::document::ValidationCache::default(),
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
            if error.kind() == io::ErrorKind::InvalidInput && error.raw_os_error().is_none() {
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
            // Системный EINVAL на закрытом сокете не означает ошибку размера пакета.
            Err(error)
                if error.kind() == io::ErrorKind::InvalidInput
                    && error.raw_os_error().is_none() =>
            {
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
                if events
                    .iter()
                    .try_for_each(|e| next.receive_with_cache(e, &mut self.validation))
                    .is_err()
                {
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
    fn compressed_json_respects_the_exact_limit_and_checksum_across_chunks() {
        use flate2::{Compression, write::ZlibEncoder};
        let original = vec![b'x'; 65_536];
        let mut writer = ZlibEncoder::new(Vec::new(), Compression::fast());
        writer.write_all(&original).expect("write zlib");
        let mut encoded = writer.finish().expect("compressed");
        assert_eq!(
            decode_zlib(&encoded, 65_536).expect("exact limit"),
            original
        );
        assert!(decode_zlib(&encoded, 65_535).is_err());
        assert!(decode_zlib(&[], 65_536).is_err());
        *encoded.last_mut().expect("checksum") ^= 1;
        assert!(decode_zlib(&encoded, 65_536).is_err());
    }

    #[test]
    fn damaged_compressed_frames_reject_truncated_or_trailing_bytes_after_valid_json() {
        let value = "Линия".repeat(250_000);
        let mut frame = Vec::new();
        write_packet(&mut frame, &value).expect("compressed request");
        assert_eq!(frame[4], b'Z');
        assert_eq!(
            read_packet::<String>(&mut frame.as_slice()).expect("read"),
            value
        );

        for delta in [-4, -1, 1] {
            let mut damaged = frame.clone();
            damaged.resize(damaged.len().checked_add_signed(delta).expect("length"), 0);
            let payload = u32::try_from(damaged.len() - 4).expect("size");
            damaged[..4].copy_from_slice(&payload.to_be_bytes());
            assert_eq!(
                read_packet::<String>(&mut damaged.as_slice())
                    .expect_err("invalid stream")
                    .kind(),
                io::ErrorKind::InvalidData,
                "{delta}",
            );
        }
    }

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
    fn local_responses_use_the_same_protocol_without_compressing_the_document() {
        let value = "Линия".repeat(250_000);
        let mut bytes = Vec::new();
        LocalReplies::default()
            .write(&mut bytes, &Err(value.clone()))
            .expect("reply");
        assert_eq!(bytes[4], b'{');
        let mut input = bytes.as_slice();
        let reply = read_frame::<Result<Reply, String>>(&mut input, MAX_JSON).expect("frame");
        assert!(matches!(reply, Err(text) if text == value));
        assert_eq!(input.len(), 0);
    }

    #[test]
    fn reopening_a_snapshot_honors_project_visibility_and_latest_changes() {
        let local = LocalReplies::default();
        let mut state = Arc::new(Snapshot::new(crate::document::Document::starter()));
        let read = |state: &Arc<Snapshot>, location: ProjectLocation| {
            let mut wire = Vec::new();
            let reply = Ok(Reply::Snapshot(Arc::clone(state), location.clone()));
            local.write(&mut wire, &reply).expect("reply");
            let mut input = wire.as_slice();
            let Ok(Reply::Snapshot(reloaded, label)) =
                read_frame::<Result<Reply, String>>(&mut input, MAX_JSON).expect("frame")
            else {
                panic!("expected document")
            };
            assert_eq!(label, location);
            assert_eq!(reloaded, *state);
            assert_eq!(input.len(), 0);
        };
        let project = ProjectLocation::Named("Закрытый проект".into());
        read(&state, project.clone());
        read(&state, project);
        read(&state, ProjectLocation::Shared);
        Arc::make_mut(&mut state).document.name = "Правка".into();
        read(&state, ProjectLocation::Shared);
        let mut wire = Vec::new();
        local
            .write(&mut wire, &Err("denied".into()))
            .expect("reply");
        assert!(
            matches!(read_frame::<Result<Reply,String>>(&mut wire.as_slice(), MAX_JSON),Ok(Err(e)) if e=="denied")
        );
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
