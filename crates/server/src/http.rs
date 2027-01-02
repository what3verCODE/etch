//! Граница браузерного прототипа. Роль определяет сервер по ключу подключения.
mod files;
mod fonts;
mod mcp;
use crate::team::digest;
use axum::{
    Router,
    body::Bytes,
    extract::{
        DefaultBodyLimit, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::Response,
    routing::{get, post},
};
use etch_client::Client;
use etch_core::{
    protocol::{Actor, Reply, Request, VERSION},
    transport::{MAX_JSON, bounded_json},
};
use std::{path::Path, sync::Arc, time::Duration};

#[derive(Clone)]
struct Service {
    profile: std::path::PathBuf,
    verifier: [u8; 32],
    agent: [u8; 32],
    fonts: Arc<fonts::Shared>,
}

impl Service {
    fn role(&self, secret: &str) -> Option<Actor> {
        let hash = digest(secret);
        if constant_time_eq::constant_time_eq(&self.verifier, &hash) {
            Some(Actor::Designer)
        } else if constant_time_eq::constant_time_eq(&self.agent, &hash) {
            Some(Actor::Agent)
        } else {
            None
        }
    }

    fn client(&self, role: Actor) -> Result<Client, String> {
        crate::connect(self.profile.clone(), role)
    }
}

/// Запускает владеющий профилем сервис и HTTP в одном процессе.
///
/// # Errors
/// Ошибка открытия базы, шрифтов или сетевого порта останавливает запуск.
pub fn serve_web(profile: &Path, database: &str, token: &str, agent: &str) -> Result<(), String> {
    if token == agent
        || [token, agent].iter().any(|key| {
            !(32..=512).contains(&key.len()) || !key.bytes().all(|b| b.is_ascii_graphic())
        })
    {
        return Err(
            "Для редактора и MCP нужны разные ключи из 32–512 печатных ASCII-символов без пробелов"
                .into(),
        );
    }
    let state = Service {
        profile: profile.to_owned(),
        verifier: digest(token),
        agent: digest(agent),
        fonts: Arc::new(fonts::load(profile)?),
    };
    state.fonts.install()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("0.0.0.0:8080"))
        .map_err(|e| e.to_string())?;
    crate::local::start(profile, Some(database), Some(0), || {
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
                .route_layer(middleware::from_fn_with_state(service.clone(), authorize)),
        )
        .route("/api/ws", get(upgrade))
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
    let role = bearer
        .and_then(|s| service.role(s))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    request.extensions_mut().insert(role);
    Ok(next.run(request).await)
}

async fn upgrade(State(service): State<Service>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(MAX_JSON as usize)
        .max_frame_size(MAX_JSON as usize)
        .on_upgrade(move |socket| session(socket, service))
}

async fn authenticate(socket: &mut WebSocket, service: Service) -> Result<Client, String> {
    let Some(Ok(Message::Binary(data))) = socket.recv().await else {
        return Err("expected hello".into());
    };
    if data.len() > 4096 {
        return Err("invalid hello".into());
    }
    let (version, token): (u16, String) =
        serde_json::from_slice(&data).map_err(|_| "invalid hello")?;
    let role = service
        .role(&token)
        .ok_or("invalid version or access token")?;
    if version != VERSION {
        return Err("invalid version or access token".into());
    }
    tokio::task::spawn_blocking(move || service.client(role))
        .await
        .map_err(|_| "service unavailable")?
}

async fn session(mut socket: WebSocket, service: Service) {
    let Ok(result) =
        tokio::time::timeout(Duration::from_secs(8), authenticate(&mut socket, service)).await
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
        let Ok((next, reply)) = tokio::task::spawn_blocking(move || {
            let result = dispatch(&mut client, &data);
            (client, bounded_json(&result))
        })
        .await
        else {
            break;
        };
        client = next;
        let Ok(bytes) = reply else { break };
        if socket.send(Message::Binary(bytes.into())).await.is_err() {
            break;
        }
    }
}

fn dispatch(client: &mut Client, data: &Bytes) -> Result<Reply, String> {
    let request = serde_json::from_slice(data).map_err(|_| "invalid request")?;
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
        let token = new_id();
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("address"));
        let agent = new_id();
        let state = Service {
            profile: profile.to_owned(),
            verifier: digest(&token),
            agent: digest(&agent),
            fonts: Arc::default(),
        };
        let (ready, started) = mpsc::channel();
        thread::scope(|scope| {
            let host = scope.spawn(|| {
                crate::local::start(profile, None, None, || {
                    ready.send(()).map_err(|e| e.to_string())
                })
            });
            started.recv_timeout(Duration::from_secs(8)).expect("ready");
            let server = runtime.spawn(async move { axum::serve(listener, router(state)).await });
            let wrong = Remote::new(&url, new_id()).expect("url");
            assert!(wrong.post("fonts", &[]).is_err());
            assert!(
                wrong
                    .post("fonts/upload", epaint_default_fonts::HACK_REGULAR)
                    .is_err()
            );
            assert!(Client::remote(wrong).is_err());
            let designer = Remote::new(&url, token.clone()).expect("url");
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
            exercise(&url, token, profile);
            drop(mcp);
            server.abort();
            host.join().expect("thread").expect("service");
        });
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
