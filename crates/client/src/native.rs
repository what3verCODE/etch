use super::{Client, Remote};
use etch_core::{
    protocol::{Reply, Request, VERSION},
    transport::{MAX_JSON, SESSION_TIMEOUT, WS_CHUNK, read_reply, write_packet},
};
use std::{io, net::TcpStream, sync::Arc, time::Duration};

const DOCUMENT_TIMEOUT: Duration = Duration::from_secs(32);

enum Stream {
    Tcp(TcpStream),
    Web(Box<tungstenite::WebSocket<TcpStream>>),
    Direct(Box<dyn Fn(Request) -> Result<Reply, String> + Send + Sync>),
}

pub struct Connection {
    stream: Option<Stream>,
    reconnect: Arc<dyn Fn() -> Result<Stream, String> + Send + Sync>,
}

impl Client {
    /// Opens a separate in-process session for each client, including forks.
    ///
    /// # Errors
    /// Returns the session factory's error if the service is unavailable.
    pub fn in_process<F>(
        open: impl Fn() -> Result<F, String> + Send + Sync + 'static,
    ) -> Result<Self, String>
    where
        F: Fn(Request) -> Result<Reply, String> + Send + Sync + 'static,
    {
        Self::connect(
            move || open().map(|session| Stream::Direct(Box::new(session))),
            None,
        )
    }

    /// # Errors
    /// The profile must be reachable and accept the supplied session.
    pub fn open(
        connector: impl Fn() -> Result<TcpStream, String> + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::connect(move || connector().map(Stream::Tcp), None)
    }

    /// # Errors
    /// Возвращает ошибку подключения или аутентификации сервиса.
    pub fn remote(service: Remote) -> Result<Self, String> {
        let endpoint = service.clone();
        Self::connect(move || endpoint.socket(), Some(service))
    }

    fn connect(
        connector: impl Fn() -> Result<Stream, String> + Send + Sync + 'static,
        remote: Option<Remote>,
    ) -> Result<Self, String> {
        Ok(Self {
            connection: Connection {
                stream: Some(connector()?),
                reconnect: Arc::new(connector),
            },
            reconnected: false,
            validation: etch_core::document::ValidationCache::default(),
            remote,
        })
    }

    /// # Errors
    /// Создаёт отдельный сеанс для уведомлений или возвращает причину отказа.
    pub fn fork(&self) -> Result<Self, String> {
        let reconnect = Arc::clone(&self.connection.reconnect);
        Self::connect(move || reconnect(), self.remote.clone())
    }

    fn replacement(&mut self) -> Result<Stream, String> {
        let stream = (self.connection.reconnect)()?;
        self.reconnected = true;
        Ok(stream)
    }

    fn exchange(
        &mut self,
        channel: Stream,
        request: &Request,
    ) -> io::Result<Result<Reply, String>> {
        let mut stream = match channel {
            Stream::Direct(_) => return Err(io::Error::other("expected network connection")),
            Stream::Tcp(stream) => stream,
            Stream::Web(mut socket) => {
                let data = etch_core::transport::bounded_json(request)?;
                let response = send(&mut socket, data)?;
                self.connection.stream = Some(Stream::Web(socket));
                return Ok(response);
            }
        };
        if let Err(error) = write_packet(&mut stream, request) {
            if error.kind() == io::ErrorKind::InvalidInput && error.raw_os_error().is_none() {
                // Size checks run before the first byte of a frame is sent.
                self.connection.stream = Some(Stream::Tcp(stream));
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
        let response = read_reply(&mut stream)?;
        if document {
            stream.set_read_timeout(Some(SESSION_TIMEOUT))?;
        }
        // Only a complete response leaves this session on a known frame boundary.
        // A late receipt on a timed-out socket must never confirm a later edit.
        self.connection.stream = Some(Stream::Tcp(stream));
        Ok(response)
    }

    /// # Errors
    /// A disconnected write is looked up, never sent a second time.
    pub fn request(&mut self, request: Request) -> Result<Reply, String> {
        if let Some(Stream::Direct(send)) = &self.connection.stream {
            return send(request);
        }
        let stream = self
            .connection
            .stream
            .take()
            .map_or_else(|| self.replacement(), Ok)?;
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
}
type Socket = tungstenite::WebSocket<TcpStream>;

fn send<T: serde::de::DeserializeOwned>(socket: &mut Socket, data: Vec<u8>) -> io::Result<T> {
    socket
        .send(tungstenite::Message::Binary(data.into()))
        .map_err(io::Error::other)?;
    let first = binary(socket)?;
    let [0, a, b, c, d] = first.as_ref() else {
        return serde_json::from_slice(&first).map_err(io::Error::other);
    };
    let size = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
    if size <= WS_CHUNK || size > MAX_JSON as usize {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut json = Vec::with_capacity(size);
    while json.len() < size {
        let chunk = binary(socket)?;
        if chunk.len() != WS_CHUNK.min(size - json.len()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        json.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&json).map_err(io::Error::other)
}

fn binary(socket: &mut Socket) -> io::Result<tungstenite::Bytes> {
    loop {
        match socket.read().map_err(io::Error::other)? {
            tungstenite::Message::Binary(bytes) => return Ok(bytes),
            tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_) => (),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

#[derive(serde::Deserialize)]
pub struct Account {
    #[serde(default)]
    pub setup: bool,
    #[serde(default)]
    pub registration: bool,
    pub profile: Option<Profile>,
}
#[derive(serde::Deserialize)]
pub struct Profile {
    pub spaces: Vec<Space>,
}
#[derive(serde::Deserialize)]
pub struct Space {
    pub id: String,
    pub name: String,
}

fn endpoint(url: &str) -> Result<&str, String> {
    let host = url
        .trim_end_matches('/')
        .strip_prefix("http://")
        .ok_or("expected http://HOST:PORT")?;
    if host.is_empty() || host.contains(['/', '@', '?', '#']) {
        return Err("invalid Etch endpoint".into());
    }
    Ok(host)
}

fn account_request(
    url: &str,
    key: Option<&str>,
    body: &serde_json::Value,
) -> Result<(Account, Option<String>), String> {
    let mut request = ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .new_agent()
        .post(format!("{}/api/account", url.trim_end_matches('/')))
        .header("Content-Type", "application/json");
    if let Some(key) = key {
        request = request.header("Cookie", format!("etch_session={key}"));
    }
    let mut reply = request.send(body.to_string()).map_err(|e| e.to_string())?;
    let token = reply
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .and_then(|v| v.strip_prefix("etch_session="))
        .map(str::to_owned);
    let bytes = reply
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    if !reply.status().is_success() {
        let message = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default();
        return Err(message["error"]
            .as_str()
            .unwrap_or("Вход недоступен. Повтори попытку позже.")
            .into());
    }
    Ok((
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())?,
        token,
    ))
}

impl Remote {
    /// # Errors
    /// Возвращает ошибку, если сервер не сообщил доступные способы входа.
    pub fn account_status(url: &str) -> Result<Account, String> {
        let host = endpoint(url)?;
        account_request(
            &format!("http://{host}"),
            None,
            &serde_json::json!({"action":"status"}),
        )
        .map(|r| r.0)
    }

    /// # Errors
    /// Возвращает отказ сервиса или ошибку соединения.
    pub fn sign_in(
        url: &str,
        action: &str,
        login: &str,
        password: &str,
    ) -> Result<(Self, Vec<Space>), String> {
        endpoint(url)?;
        let (_, key) = account_request(
            url,
            None,
            &serde_json::json!({"action":action,"login":login,"password":password}),
        )?;
        let key = key.ok_or("Сервис не открыл сессию")?;
        let (account, _) =
            account_request(url, Some(&key), &serde_json::json!({"action":"status"}))?;
        let spaces = account.profile.ok_or("Сессия истекла")?.spaces;
        Ok((Self::new(url, key)?, spaces))
    }

    /// # Errors
    /// Отклоняет недоступное пространство или истёкшую сессию.
    pub fn switch_space(&self, id: &str) -> Result<(), String> {
        account_request(
            &format!("http://{}", self.host),
            Some(&self.token),
            &serde_json::json!({"action":"switch","id":id}),
        )
        .map(|_| ())
    }

    /// # Errors
    /// При отсутствии связи сервер удалит сессию по сроку действия.
    pub fn logout(&self) -> Result<(), String> {
        account_request(
            &format!("http://{}", self.host),
            Some(&self.token),
            &serde_json::json!({"action":"logout"}),
        )
        .map(|_| ())
    }

    #[must_use]
    pub fn link(&self, address: &str) -> String {
        format!("http://{}/#{address}", self.host)
    }

    /// # Errors
    /// Принимает адрес HTTP без пути и секрет для локального сервиса или туннеля.
    pub fn new(url: &str, token: String) -> Result<Self, String> {
        let host = endpoint(url)?;
        if token.is_empty() {
            return Err("invalid Etch endpoint".into());
        }
        Ok(Self {
            host: host.to_owned(),
            token,
        })
    }

    fn socket(&self) -> Result<Stream, String> {
        let tcp = TcpStream::connect(&self.host).map_err(|e| e.to_string())?;
        tcp.set_read_timeout(Some(DOCUMENT_TIMEOUT))
            .and_then(|()| tcp.set_write_timeout(Some(DOCUMENT_TIMEOUT)))
            .map_err(|e| e.to_string())?;
        let limit = Some(etch_core::transport::MAX_JSON as usize);
        let config = tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(limit)
            .max_frame_size(limit);
        let (mut socket, _) = tungstenite::client::client_with_config(
            format!("ws://{}/api/ws?chunks=1", self.host),
            tcp,
            Some(config),
        )
        .map_err(|e| e.to_string())?;
        let hello = serde_json::to_vec(&(VERSION, &self.token)).map_err(|e| e.to_string())?;
        send::<Result<(), String>>(&mut socket, hello).map_err(|e| e.to_string())??;
        Ok(Stream::Web(Box::new(socket)))
    }

    /// # Errors
    /// Передаёт только содержимое файла. При потере ответа импорт не повторяется.
    pub fn post(&self, path: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        let mut reply = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(120)))
            .http_status_as_error(false)
            .build()
            .new_agent()
            .post(format!("http://{}/api/{path}", self.host))
            .header("Content-Type", "application/json")
            .header("Authorization", format!("Bearer {}", self.token))
            .send(data)
            .map_err(|e| e.to_string())?;
        let body = reply
            .body_mut()
            .with_config()
            .limit(u64::from(etch_core::transport::MAX_JSON))
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        if reply.status().is_success() {
            Ok(body)
        } else {
            Err(String::from_utf8_lossy(&body).into_owned())
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use etch_core::protocol::{Receipt, Write};
    use etch_core::{
        protocol::{Hello, VERSION},
        transport::{connect, read_packet, write_reply},
    };
    use std::net::Ipv4Addr;

    #[test]
    fn a_chunked_reply_ends_before_the_next_response() {
        use tungstenite::{Message, protocol::Role};
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let tcp = TcpStream::connect(listener.local_addr().expect("address")).expect("connect");
        tcp.set_read_timeout(Some(SESSION_TIMEOUT))
            .expect("timeout");
        let mut client = Socket::from_raw_socket(tcp, Role::Client, None);
        let mut server =
            Socket::from_raw_socket(listener.accept().expect("accept").0, Role::Server, None);
        let expected = "я".repeat(32 * 1024);
        let json = serde_json::to_vec(&expected).expect("json");
        let length = u32::try_from(json.len()).expect("length");
        let worker = std::thread::spawn(move || {
            server.read().expect("first request");
            let header = [vec![0], length.to_le_bytes().to_vec()].concat();
            server.send(Message::Binary(header.into())).expect("header");
            for chunk in json.chunks(64 * 1024) {
                server
                    .send(Message::Binary(chunk.to_vec().into()))
                    .expect("chunk");
            }
            server.read().expect("second request");
            server
                .send(Message::binary(b"true".to_vec()))
                .expect("small reply");
        });
        assert_eq!(
            send::<String>(&mut client, vec![]).expect("large reply"),
            expected
        );
        assert!(send::<bool>(&mut client, vec![]).expect("small reply"));
        worker.join().expect("server");
    }

    #[test]
    fn a_lost_management_response_never_repeats_a_confirmation() {
        use etch_core::team::{Management, Team};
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
        use etch_core::protocol::Action;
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
        use etch_core::protocol::{Action, Actor};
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
}
