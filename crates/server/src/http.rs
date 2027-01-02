//! HTTP и WebSocket для браузера, Desktop и MCP. Права проверяет сервер.
mod account;
mod files;
mod fonts;
mod mcp;
mod oauth;
use crate::team::{AgentAccess, Session, digest};
use axum::{
    Router,
    body::Bytes,
    extract::{
        DefaultBodyLimit, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{
        StatusCode,
        header::{self, AUTHORIZATION},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use etch_client::Client;
use etch_core::{
    protocol::{Actor, Reply, Request, VERSION},
    transport::{MAX_JSON, WS_CHUNK, bounded_json},
};
use std::{path::Path, sync::Arc, time::Duration};

#[derive(Clone)]
struct Service {
    server: Arc<crate::local::Shared>,
    transfers: Arc<tokio::sync::Semaphore>,
    profile: std::path::PathBuf,
    passwords: Arc<tokio::sync::Semaphore>,
    registration: bool,
    oauth: Arc<oauth::Pending>,
    links: Arc<mcp::Links>,
    fonts: Arc<fonts::Shared>,
}

impl Service {
    async fn ticket(&self, secret: String, machine: bool) -> Result<Session, String> {
        let key = digest(&secret);
        let server = Arc::clone(&self.server);
        tokio::task::spawn_blocking(move || {
            server.account(|s| {
                if machine && s.registry.accounts.oauth_login(&key).is_ok() {
                    return Ok(Session::Application(AgentAccess::OAuth(key)));
                }
                s.resume(key)
            })
        })
        .await
        .map_err(|_| "service unavailable")?
    }

    fn client(&self, ticket: Session) -> Result<Client, String> {
        self.server.client(ticket)
    }
}

/// Запускает владеющий профилем сервис и HTTP в одном процессе.
///
/// # Errors
/// Ошибка открытия базы, шрифтов или сетевого порта останавливает запуск.
pub fn serve_web(profile: &Path, database: &str, registration: bool) -> Result<(), String> {
    let fonts = Arc::new(fonts::load(profile)?);
    fonts.install()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("0.0.0.0:8080"))
        .map_err(|e| e.to_string())?;
    crate::local::start(profile, Some(database), Some(0), |server| {
        let state = Service {
            server,
            transfers: Arc::new(tokio::sync::Semaphore::new(2)),
            profile: profile.to_owned(),
            passwords: Arc::new(tokio::sync::Semaphore::new(2)),
            registration,
            oauth: Arc::default(),
            links: Arc::new(mcp::Links::open(profile).map_err(|e| e.to_string())?),
            fonts,
        };
        // Runtime живёт до завершения основного цикла сервиса.
        runtime.spawn(async move {
            if let Err(why) = axum::serve(listener, router(state)).await {
                eprintln!("HTTP: {why}");
            }
        });
        Ok(())
    })
}

fn router(service: Service) -> Router {
    Router::new()
        .route("/api/fonts", post(fonts::list))
        .route("/api/fonts/catalog", post(fonts::catalog))
        .route(
            "/api/fonts/upload",
            post(fonts::upload).layer(DefaultBodyLimit::max(fonts::MAX_FILE)),
        )
        .route("/api/fonts/{id}", post(fonts::download))
        .route("/api/import/{kind}", post(files::import))
        .route("/api/export", post(files::export))
        .layer(DefaultBodyLimit::max(MAX_JSON as usize))
        .route_layer(middleware::from_fn_with_state(service.clone(), authorize))
        .route(
            "/mcp",
            post(mcp::message)
                .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
                .route_layer(middleware::from_fn_with_state(service.clone(), authorize))
                .layer(middleware::from_fn(oauth::challenge)),
        )
        .route(
            "/api/account",
            post(account::handle).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/api/ws", get(upgrade))
        .merge(oauth::routes())
        .route("/health", get(|| async { StatusCode::NO_CONTENT }))
        .with_state(service)
}

async fn authorize(
    State(service): State<Service>,
    mut request: axum::extract::Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let bearer = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let headers = request.headers();
    if bearer.is_some() && headers.contains_key(header::ORIGIN) {
        return Err(StatusCode::FORBIDDEN);
    }
    let access = if request.uri().path() == "/mcp"
        && let Some(query) = request.uri().query()
    {
        if headers.contains_key(header::ORIGIN) || headers.contains_key(AUTHORIZATION) {
            return Err(StatusCode::FORBIDDEN);
        }
        let home = query
            .strip_prefix("token=")
            .and_then(|token| service.links.verify(token))
            .ok_or(StatusCode::UNAUTHORIZED)?;
        Session::Application(AgentAccess::Personal(home))
    } else {
        let (secret, machine) = if let Some(token) = bearer {
            (token.to_owned(), !headers.contains_key(header::ORIGIN))
        } else if account::same_origin(headers) {
            (
                account::cookie(headers).ok_or(StatusCode::UNAUTHORIZED)?,
                false,
            )
        } else {
            return Err(StatusCode::UNAUTHORIZED);
        };
        service
            .ticket(secret, machine)
            .await
            .map_err(|_| StatusCode::UNAUTHORIZED)?
    };
    let ticket = access.clone();
    let server = Arc::clone(&service.server);
    let role = tokio::task::spawn_blocking(move || {
        server.account(|s| s.registry.identity(&ticket).map(|who| who.role))
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .map_err(|_| StatusCode::UNAUTHORIZED)?;
    request.extensions_mut().insert(access);
    request.extensions_mut().insert(role);
    Ok(next.run(request).await)
}

async fn upgrade(
    State(service): State<Service>,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let browser = headers.contains_key(header::ORIGIN);
    if browser && !account::same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let cookie = browser.then(|| account::cookie(&headers)).flatten();
    let chunks = uri.query() == Some("chunks=1");
    ws.max_message_size(MAX_JSON as usize)
        .max_frame_size(MAX_JSON as usize)
        .on_upgrade(move |socket| session(socket, service, chunks, cookie, browser))
}

async fn authenticate(
    socket: &mut WebSocket,
    service: &Service,
    cookie: Option<String>,
    browser: bool,
) -> Result<Client, String> {
    let Some(Ok(Message::Binary(data))) = socket.recv().await else {
        return Err("expected hello".into());
    };
    if data.len() > 4096 {
        return Err("invalid hello".into());
    }
    let (version, token): (u16, String) =
        serde_json::from_slice(&data).map_err(|_| "invalid hello")?;
    if version != VERSION {
        return Err("invalid version or access token".into());
    }
    let secret = if browser {
        cookie.ok_or("session expired")?
    } else {
        token
    };
    let ticket = service
        .ticket(secret, !browser)
        .await
        .map_err(|_| "session expired")?;
    service.client(ticket)
}

async fn send_reply(
    socket: &mut WebSocket,
    bytes: Vec<u8>,
    chunks: bool,
) -> Result<(), axum::Error> {
    if !chunks || bytes.len() <= WS_CHUNK {
        return socket.send(Message::Binary(bytes.into())).await;
    }
    let size = u32::try_from(bytes.len()).map_err(axum::Error::new)?;
    let mut header = vec![0];
    header.extend_from_slice(&size.to_le_bytes());
    socket.send(Message::Binary(header.into())).await?;
    // Tungstenite keeps its largest send buffer for the life of the connection.
    let mut remaining = Bytes::from(bytes);
    while !remaining.is_empty() {
        let part = remaining.split_to(remaining.len().min(WS_CHUNK));
        socket.send(Message::Binary(part)).await?;
    }
    Ok(())
}

async fn session(
    mut socket: WebSocket,
    service: Service,
    chunks: bool,
    cookie: Option<String>,
    browser: bool,
) {
    let Ok(result) = tokio::time::timeout(
        Duration::from_secs(8),
        authenticate(&mut socket, &service, cookie, browser),
    )
    .await
    else {
        return;
    };
    let Ok(hello) = bounded_json(&result.as_ref().map(|_| ())) else {
        return;
    };
    if socket.send(Message::Binary(hello.into())).await.is_err() {
        return;
    }
    let Ok(mut client) = result else { return };
    while let Some(Ok(message)) = socket.recv().await {
        let data = match message {
            Message::Binary(data) => data,
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => break,
        };
        let Ok(request) = tokio::task::spawn_blocking(move || {
            serde_json::from_slice::<Request>(&data).map_err(|_| "invalid request".to_owned())
        })
        .await
        else {
            break;
        };
        // Slow peers hold a slot until the last byte is sent. Watch never takes one.
        let _transfer = if matches!(request, Ok(Request::Read { .. } | Request::Version { .. })) {
            let Ok(permit) = service.transfers.acquire().await else {
                break;
            };
            Some(permit)
        } else {
            None
        };
        let Ok((next, reply)) = tokio::task::spawn_blocking(move || {
            let result = request.and_then(|request| dispatch(&mut client, request));
            (client, bounded_json(&result))
        })
        .await
        else {
            break;
        };
        client = next;
        let Ok(bytes) = reply else { break };
        let send = send_reply(&mut socket, bytes, chunks);
        if !matches!(
            tokio::time::timeout(Duration::from_secs(30), send).await,
            Ok(Ok(()))
        ) {
            break;
        }
    }
}

fn dispatch(client: &mut Client, request: Request) -> Result<Reply, String> {
    match request {
        Request::Manage(_) | Request::ManageAt { .. } => Err("forbidden: local owner only".into()),
        _ => client.request(request),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use etch_client::{Export, Imported, Output, Remote};
    use etch_core::{
        document::new_id,
        edit::Operation,
        protocol::{Action, Write},
        team::Management,
    };
    use std::{sync::mpsc, thread};

    #[test]
    fn web_and_native_sessions_share_commits_undo_and_portable_documents() {
        let folder = tempfile::tempdir().expect("profile");
        let profile = folder.path();
        let password = new_id();

        with_service(profile, |url| {
            let wrong = Remote::new(&url, new_id()).expect("url");
            assert!(wrong.post("fonts", &[]).is_err());
            assert!(
                wrong
                    .post("fonts/upload", epaint_default_fonts::HACK_REGULAR)
                    .is_err()
            );
            assert!(Client::remote(wrong).is_err());
            assert!(Remote::sign_in(&url, "register", "guest", &password).is_err());
            let setup_available = || {
                let mut reply = ureq::post(format!("{url}/api/account"))
                    .header("Host", "10.0.0.7:8080")
                    .header("Origin", "http://10.0.0.7:8080")
                    .header("Content-Type", "application/json")
                    .send(r#"{"action":"status"}"#)
                    .expect("LAN status");
                let status: serde_json::Value =
                    serde_json::from_slice(&reply.body_mut().read_to_vec().expect("body"))
                        .expect("status");
                status["setup"].as_bool().expect("setup")
            };
            assert!(setup_available());
            let token = sign_in(&url, "setup", "owner", &password);
            assert!(!setup_available());
            let designer = Remote::new(&url, token.clone()).expect("url");
            let agent = oauth_login(&url, &token, "owner", "10.10.10.11:8080");
            exercise_mcp(&url, &token, &agent);
            let agent = Remote::new(&url, agent).expect("url");
            let font = epaint_default_fonts::HACK_REGULAR;
            assert_eq!(designer.post("fonts", &[]).expect("empty"), b"[]");
            assert!(designer.post("fonts/upload", b"invalid").is_err());
            assert!(!profile.join("fonts").exists());
            let id =
                String::from_utf8(agent.post("fonts/upload", font).expect("upload")).expect("id");
            assert_eq!(
                designer.post("fonts/upload", font).expect("duplicate"),
                id.as_bytes()
            );
            assert_eq!(agent.post(&format!("fonts/{id}"), &[]).expect("read"), font);
            assert_eq!(
                designer.post("fonts", &[]).expect("list"),
                format!(r#"["{id}"]"#).as_bytes()
            );
            let catalog: serde_json::Value =
                serde_json::from_slice(&agent.post("fonts/catalog", &[]).expect("catalog"))
                    .expect("json");
            assert_eq!(catalog[&id][0]["family"], "Hack");
            let mut mcp = Client::remote(agent).expect("MCP");
            assert_eq!(mcp.identity().expect("role").role, Actor::Agent);
            exercise(&url, token.clone(), profile);
            accounts(&url, &token, &password);
            drop(mcp);
        });
    }

    fn with_service<T>(profile: &Path, work: impl FnOnce(String) -> T) -> T {
        let (ready, started) = mpsc::channel();
        thread::scope(|scope| {
            // Drop HTTP clients before joining the host, even if an assertion fails.
            let runtime = tokio::runtime::Runtime::new().expect("runtime");
            let listener = runtime
                .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
                .expect("bind");
            let url = format!("http://{}", listener.local_addr().expect("address"));
            let host = scope.spawn(|| {
                crate::local::start(profile, None, None, |server| {
                    ready.send(server).map_err(|e| e.to_string())
                })
            });
            let state = Service {
                server: started.recv_timeout(Duration::from_secs(8)).expect("ready"),
                transfers: Arc::new(tokio::sync::Semaphore::new(2)),
                profile: profile.to_owned(),
                passwords: Arc::new(tokio::sync::Semaphore::new(2)),
                registration: true,
                oauth: Arc::default(),
                links: Arc::new(mcp::Links::open(profile).expect("MCP links")),
                fonts: Arc::default(),
            };
            let server = runtime.spawn(async move { axum::serve(listener, router(state)).await });
            let guard =
                crate::connect(profile.to_owned(), Actor::Viewer).expect("keep service alive");
            let result = work(url);
            drop(guard);
            server.abort();
            host.join().expect("thread").expect("service");
            result
        })
    }

    fn personal_link(url: &str, key: &str) -> String {
        let link = account_command(url, key, &serde_json::json!({"action":"mcp_link"}));
        link["token"].as_str().expect("personal link").to_owned()
    }

    #[test]
    fn personal_link_survives_copy_switch_logout_and_restart() {
        let folder = tempfile::tempdir().expect("profile");
        let password = new_id();
        let link = with_service(folder.path(), |url| {
            let owner = sign_in(&url, "setup", "owner", &password);
            let link = personal_link(&url, &owner);
            assert_eq!(digest(&link), digest(&personal_link(&url, &owner)));
            account_command(
                &url,
                &owner,
                &serde_json::json!({"action":"create_team","name":"Design"}),
            );
            assert_eq!(digest(&link), digest(&personal_link(&url, &owner)));
            let other = sign_in(&url, "register", "guest", &password);
            assert_ne!(digest(&link), digest(&personal_link(&url, &other)));
            account_command(&url, &owner, &serde_json::json!({"action":"logout"}));
            assert!(link_catalog(&url, &link).is_some());
            link
        });
        with_service(folder.path(), |url| {
            assert!(link_catalog(&url, &link).is_some());
            let owner = sign_in(&url, "login", "owner", &password);
            assert_eq!(digest(&link), digest(&personal_link(&url, &owner)));
            assert!(link_catalog(&url, &format!("{link}x")).is_none());
        });
    }

    fn sign_in(url: &str, action: &str, login: &str, password: &str) -> String {
        let body = serde_json::json!({"action":action,"login":login,"password":password});
        let response = ureq::post(format!("{url}/api/account"))
            .header("Host", "10.0.0.7:8080")
            .header("Origin", "http://10.0.0.7:8080")
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .expect("sign in");
        response.headers()["set-cookie"]
            .to_str()
            .expect("cookie")
            .split(';')
            .next()
            .expect("value")
            .strip_prefix("etch_session=")
            .expect("session")
            .to_owned()
    }

    fn link_catalog(url: &str, token: &str) -> Option<Vec<String>> {
        let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_documents"}});
        let response = ureq::post(format!("{url}/mcp?token={token}"))
            .config()
            .http_status_as_error(false)
            .build()
            .header("Host", "10.10.10.11:8080")
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .expect("call");
        if response.status() == 401 {
            return None;
        }
        assert_eq!(response.status(), 200);
        let reply = read(response);
        let items: serde_json::Value = serde_json::from_str(
            reply["result"]["content"][0]["text"]
                .as_str()
                .expect("text"),
        )
        .expect("catalog");
        let mut documents: Vec<_> = items["documents"]
            .as_array()
            .expect("documents")
            .iter()
            .map(|d| d["id"].as_str().expect("id").to_owned())
            .collect();
        documents.sort();
        Some(documents)
    }

    fn account_command(url: &str, session: &str, body: &serde_json::Value) -> serde_json::Value {
        let mut response = ureq::post(format!("{url}/api/account"))
            .header("Content-Type", "application/json")
            .header("Cookie", format!("etch_session={session}"))
            .send(body.to_string())
            .expect("account command");
        serde_json::from_slice::<serde_json::Value>(
            &response.body_mut().read_to_vec().expect("body"),
        )
        .expect("response")
    }

    fn accounts(url: &str, key: &str, password: &str) {
        use serde_json::json;
        let command = |session: &str, body| account_command(url, session, &body);
        let status = || command(key, json!({"action":"status"}));
        assert_eq!(status()["profile"]["login"], "owner");
        assert!(Remote::sign_in(url, "setup", "another", password).is_err());
        assert!(Remote::sign_in(url, "login", "owner", "not the password").is_err());
        let (owner, _) = Remote::sign_in(url, "login", "OWNER", password).expect("desktop sign-in");
        let mut desktop = Client::remote(owner.clone()).expect("desktop session");
        assert!(desktop.read("studio").is_ok());
        let second = sign_in(url, "register", "guest", password);
        assert!(Remote::sign_in(url, "register", "GUEST", "another password").is_err());
        let mut guest = Client::remote(Remote::new(url, second.clone()).expect("guest"))
            .expect("guest session");
        assert_eq!(guest.list().expect("private").len(), 0);
        assert!(guest.read("studio").is_err());
        let create = |id: &str| {
            let mut doc = crate::studio();
            doc.id = id.into();
            Write {
                document: id.into(),
                key: new_id(),
                action: Action::Create {
                    document: doc,
                    project: None,
                },
            }
        };
        guest.write(create("private")).expect("personal draft");
        assert!(desktop.read("private").is_err());
        command(key, json!({"action":"create_team","name":"Design"}));
        command(
            key,
            json!({"action":"member","login":"guest","role":"viewer"}),
        );
        let mut team =
            Client::remote(Remote::new(url, key.into()).expect("team")).expect("session");
        team.write(create("shared")).expect("shared document");
        let secret = check_link(url, &second);
        let mut assistant = viewer_agent(url, &second);
        let spaces = command(&second, json!({"action":"status"}));
        let space = &spaces["profile"]["spaces"][1];
        assert_eq!(space["name"], "Design");
        command(&second, json!({"action":"switch","id":space["id"]}));
        assert!(guest.read("private").is_err());
        let mut viewer =
            Client::remote(Remote::new(url, second).expect("viewer")).expect("session");
        assert!(viewer.read("shared").is_ok());
        assert!(viewer.write(create("forbidden")).is_err());
        command(key, json!({"action":"member","login":"guest","role":null}));
        assert!(viewer.read("shared").is_err());
        assert!(assistant.read("shared").is_err());
        assert_eq!(assistant.list().expect("personal only").len(), 1);
        assert_eq!(
            link_catalog(url, &secret).expect("private only"),
            ["private"]
        );
        command(key, json!({"action":"logout"}));
        assert!(team.list().is_err());
        assert!(status()["profile"].is_null());
        assert!(desktop.read("studio").is_ok());
        owner.logout().expect("sign out");
        assert!(desktop.read("studio").is_err());
    }

    fn viewer_agent(url: &str, key: &str) -> Client {
        let agent = oauth_login(url, key, "guest", "localhost:9002");
        let mut assistant =
            Client::remote(Remote::new(url, agent).expect("url")).expect("connected agent");
        assert_eq!(assistant.list().expect("two spaces").len(), 2);
        assert!(assistant.read("studio").is_err());
        assert!(assistant.read("private").is_ok());
        let shared = assistant.read("shared").expect("shared document");
        let edit = Write {
            document: "shared".into(),
            key: new_id(),
            action: Action::Edit {
                base: shared.revision,
                label: "Move".into(),
                operations: vec![Operation::Move {
                    id: "a".into(),
                    dx: 1.,
                    dy: 0.,
                }],
            },
        };
        assert!(assistant.write(edit).is_err());
        assistant
    }

    fn check_link(url: &str, session: &str) -> String {
        let link = account_command(url, session, &serde_json::json!({"action":"mcp_link"}));
        let secret = link["token"].as_str().expect("personal link");
        assert_eq!(
            link_catalog(url, secret).expect("catalog"),
            ["private", "shared"]
        );
        assert!(link_catalog(url, session).is_none());
        assert!(link_catalog(url, "etch_invalid").is_none());
        assert!(
            Remote::new(url, secret.into())
                .expect("url")
                .post("fonts", &[])
                .is_err()
        );
        secret.to_owned()
    }

    fn exercise(url: &str, token: String, profile: &Path) {
        let service = Remote::new(url, token).expect("url");
        let mut browser = Client::remote(service.clone()).expect("authenticated websocket");
        assert!(browser.request(Request::Manage(Management::List)).is_err());
        let mut observer = crate::connect(profile.to_owned(), Actor::Viewer).expect("observer");
        assert_eq!(browser.list().expect("fresh catalog").len(), 0);
        let write = |action| Write {
            document: "studio".into(),
            key: new_id(),
            action,
        };
        browser
            .write(write(Action::Create {
                document: crate::studio(),
                project: None,
            }))
            .expect("create first document");
        let mut view = observer.read("studio").expect("starter");
        let moved = browser
            .write(write(Action::Edit {
                base: view.revision,
                label: "Move".into(),
                operations: vec![Operation::Move {
                    id: "a".into(),
                    dx: 5.,
                    dy: 0.,
                }],
            }))
            .expect("move");
        assert!(observer.sync(&mut view).expect("sync move"));
        assert_eq!(
            view.document.layer("a").expect("layer").bounds.x.to_bits(),
            85f32.to_bits()
        );
        let mut job = Export {
            document: "studio".into(),
            sequence: view.sequence,
            page: "sample".into(),
            layers: vec![],
            output: Output::Portable,
        };
        browser
            .write(write(Action::Undo {
                base: view.revision,
                revision: moved.revision,
            }))
            .expect("undo");
        assert!(observer.sync(&mut view).expect("sync undo"));
        assert_eq!(
            view.document.layer("a").expect("layer").bounds.x.to_bits(),
            80f32.to_bits()
        );
        let export =
            |job: &Export| service.post("export", &serde_json::to_vec(job).expect("parameters"));
        assert!(export(&job).is_err());
        job.sequence = view.sequence;
        let document = export(&job).expect("download");
        let response = service.post("import/etch", &document).expect("upload");
        let imported: Imported = serde_json::from_slice(&response).expect("report");
        assert_ne!(imported.document, "studio");
        assert_eq!(imported.report["name"], view.document.name);
        assert_eq!(
            browser
                .read(&imported.document)
                .expect("copy")
                .document
                .pages
                .len(),
            view.document.pages.len()
        );
        assert!(service.post("import/etch", b"invalid").is_err());
        assert_eq!(browser.list().expect("catalog").len(), 2);
    }

    fn read(mut response: ureq::http::Response<ureq::Body>) -> serde_json::Value {
        serde_json::from_slice(&response.body_mut().read_to_vec().expect("body")).expect("json")
    }

    fn discovery(url: &str, host: &str) {
        use serde_json::json;
        let origin = format!("http://{host}");
        let challenge = ureq::post(format!("{url}/mcp"))
            .config()
            .http_status_as_error(false)
            .build()
            .header("Host", host)
            .send("{}")
            .expect("MCP challenge");
        assert_eq!(challenge.status(), 401);
        assert_eq!(
            challenge.headers()["www-authenticate"],
            format!(
                "Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource/mcp\""
            )
        );
        let discovery = read(
            ureq::get(format!("{url}/.well-known/oauth-protected-resource/mcp"))
                .header("Host", host)
                .call()
                .expect("metadata"),
        );
        assert_eq!(discovery["resource"], format!("{origin}/mcp"));
        assert_eq!(discovery["authorization_servers"], json!([origin]));
        let metadata = read(
            ureq::get(format!("{url}/.well-known/oauth-authorization-server"))
                .header("Host", host)
                .call()
                .expect("authorization server"),
        );
        assert_eq!(metadata["issuer"], origin);
        assert_eq!(
            metadata["authorization_endpoint"],
            format!("{origin}/authorize")
        );
        let secured = read(
            ureq::get(format!("{url}/.well-known/oauth-authorization-server"))
                .header("Host", "etch.example.org:8443")
                .header("X-Forwarded-Proto", "https")
                .call()
                .expect("TLS proxy"),
        );
        assert_eq!(
            secured["token_endpoint"],
            "https://etch.example.org:8443/oauth/token"
        );
    }

    fn oauth_login(url: &str, key: &str, login: &str, host: &str) -> String {
        use serde_json::json;
        discovery(url, host);
        let origin = format!("http://{host}");
        let register = |uri: &str| {
            ureq::post(format!("{url}/oauth/register"))
                .header("Host", host)
                .header("Content-Type", "application/json")
                .send(json!({"client_name":"Codex","redirect_uris":[uri]}).to_string())
        };
        assert!(register("https://example.org/callback").is_err());
        assert!(register("http://10.10.10.11:8080/callback").is_err());
        let callback = "http://127.0.0.1:39124/callback";
        let client = read(register(callback).expect("register"))["client_id"]
            .as_str()
            .expect("client")
            .to_owned();
        let approve = |redirect: &str| {
            let body = json!({
                "approve":true, "login":login,"client_id":client,"redirect_uri":redirect,
                "response_type":"code","code_challenge_method":"S256",
                "code_challenge":"E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
                "resource":format!("{origin}/mcp")
            });
            ureq::post(format!("{url}/api/oauth"))
                .header("Host", host)
                .header("Origin", &origin)
                .header("Cookie", format!("etch_session={key}"))
                .header("Content-Type", "application/json")
                .send(body.to_string())
        };
        assert!(approve("http://127.0.0.1:39125/callback").is_err());
        let exchange = |form: &str| {
            ureq::post(format!("{url}/oauth/token"))
                .header("Host", host)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .send(format!("client_id={client}&resource={origin}/mcp&{form}"))
        };
        let code = || {
            read(approve(callback).expect("approve"))["code"]
                .as_str()
                .expect("code")
                .to_owned()
        };
        let grant = |value: String, verifier: &str| {
            format!(
                "grant_type=authorization_code&code={value}&redirect_uri={callback}&code_verifier={verifier}"
            )
        };
        assert!(exchange(&grant(code(), &"a".repeat(43))).is_err());
        let form = grant(code(), "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        let tokens = read(exchange(&form).expect("exchange"));
        assert!(exchange(&form).is_err());
        let refresh = format!(
            "grant_type=refresh_token&refresh_token={}",
            tokens["refresh_token"].as_str().expect("refresh")
        );
        let rotated = read(exchange(&refresh).expect("rotate"));
        assert!(exchange(&refresh).is_err());
        rotated["access_token"].as_str().expect("access").to_owned()
    }

    fn exercise_mcp(url: &str, designer: &str, agent: &str) {
        use serde_json::json;
        let endpoint = format!("{url}/mcp");
        let post = |key: &str| {
            ureq::post(&endpoint)
                .config()
                .http_status_as_error(false)
                .build()
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {key}"))
        };
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}).to_string();
        assert_eq!(post("invalid").send(&init).expect("key").status(), 401);
        assert_eq!(post(designer).send(&init).expect("role").status(), 403);
        assert_eq!(
            post(agent)
                .header("Origin", "https://example.org")
                .send(&init)
                .expect("origin")
                .status(),
            403
        );
        assert_eq!(
            post(agent)
                .header("MCP-Protocol-Version", "unknown")
                .send(&init)
                .expect("version")
                .status(),
            400
        );
        assert_eq!(post(agent).send("{}").expect("invalid").status(), 400);
        let send = |body: &str| {
            let mut response = post(agent)
                .header("MCP-Protocol-Version", "2025-11-25")
                .send(body)
                .expect("post");
            assert_eq!(response.status(), 200);
            serde_json::from_slice::<serde_json::Value>(
                &response.body_mut().read_to_vec().expect("body"),
            )
            .expect("rpc")
        };
        assert_eq!(send(&init)["result"]["serverInfo"]["name"], "etch");
        let notification = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        assert_eq!(
            post(agent)
                .send(notification.to_string())
                .expect("initialized")
                .status(),
            202
        );
        let response = json!({"jsonrpc":"2.0","id":2,"result":{}});
        assert_eq!(
            post(agent)
                .send(response.to_string())
                .expect("response")
                .status(),
            202
        );
        for invalid in [
            json!({"jsonrpc":"2.0","id":2,"result":{},"error":{}}),
            json!({"jsonrpc":"2.0","result":{}}),
            json!({"jsonrpc":"2.0","id":2}),
        ] {
            assert_eq!(send(&invalid.to_string())["error"]["code"], -32600);
        }
        let list = send(&json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}).to_string());
        assert!(
            list["result"]["tools"]
                .as_array()
                .expect("tools")
                .iter()
                .any(|tool| tool["name"] == "add_font")
        );
        for name in ["list_documents", "list_fonts"] {
            let reply = send(
                &json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":name}})
                    .to_string(),
            );
            assert_eq!(reply["result"]["isError"], false, "{reply}");
        }
    }
}
