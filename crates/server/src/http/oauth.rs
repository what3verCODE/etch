//! OAuth for local, public MCP clients with loopback redirects and PKCE.
use super::{IntoResponse, Response, Service, State, StatusCode, account};
use crate::{
    accounts::Connection,
    now_ms,
    team::{Session, digest},
};
use axum::{
    Form, Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderMap, Uri, header},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use etch_core::document::new_id;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Mutex};

type Failure = (StatusCode, Json<Value>);
fn invalid(reason: &str) -> Failure {
    (StatusCode::BAD_REQUEST, Json(json!({"error":reason})))
}

fn unavailable() -> Failure {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error":"temporarily_unavailable"})),
    )
}

fn secret() -> String {
    format!("{}{}", new_id(), new_id())
}

fn loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

fn issuer(headers: &HeaderMap) -> Result<String, Failure> {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<axum::http::uri::Authority>().ok())
        .filter(|a| {
            let name = a.host();
            let valid_name = !name.is_empty()
                && (name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
                    || name
                        .strip_prefix('[')
                        .and_then(|s| s.strip_suffix(']'))
                        .is_some_and(|s| s.parse::<std::net::Ipv6Addr>().is_ok()));
            valid_name
                && !a.as_str().contains('@')
                && (a.as_str() == name || a.port_u16().is_some_and(|p| p != 0))
        })
        .ok_or_else(|| invalid("invalid_host"))?;
    let scheme = if headers
        .get("x-forwarded-proto")
        .is_some_and(|v| v == "https")
    {
        "https"
    } else {
        "http"
    };
    Ok(format!("{scheme}://{host}"))
}

pub(super) fn routes() -> Router<Service> {
    Router::new()
        .route("/.well-known/oauth-protected-resource/mcp", get(resource))
        .route("/.well-known/oauth-protected-resource", get(resource))
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/register", post(register))
        .route("/api/oauth", post(consent))
        .route("/oauth/token", post(token))
        .layer(DefaultBodyLimit::max(16384))
}

pub(super) async fn challenge(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if request.uri().query().is_some() {
        return next.run(request).await;
    }
    let origin = issuer(request.headers());
    let mut response = next.run(request).await;
    if response.status() == StatusCode::UNAUTHORIZED
        && let Ok(url) = origin
        && let Ok(value) =
            format!("Bearer resource_metadata=\"{url}/.well-known/oauth-protected-resource/mcp\"")
                .parse()
    {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

async fn resource(headers: HeaderMap) -> Result<Json<Value>, Failure> {
    let url = issuer(&headers)?;
    Ok(Json(
        json!({"resource":format!("{url}/mcp"),"authorization_servers":[url],"bearer_methods_supported":["header"]}),
    ))
}

async fn metadata(headers: HeaderMap) -> Result<Json<Value>, Failure> {
    let url = issuer(&headers)?;
    Ok(Json(
        json!({"issuer":url,"authorization_endpoint":format!("{url}/authorize"),"registration_endpoint":format!("{url}/oauth/register"),"token_endpoint":format!("{url}/oauth/token"),"response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],"code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"]}),
    ))
}

#[derive(Default)]
pub(super) struct Pending {
    clients: Mutex<BTreeMap<String, Client>>,
    codes: Mutex<BTreeMap<String, Code>>,
}
struct Client {
    registration: Registration,
    issuer: String,
    until: u64,
}
#[derive(Deserialize)]
struct Registration {
    client_name: Option<String>,
    redirect_uris: Vec<String>,
}
struct Code {
    client: String,
    login: String,
    issuer: String,
    redirect: String,
    challenge: String,
    until: u64,
}

fn callback(value: &str) -> bool {
    let Ok(uri) = value.parse::<Uri>() else {
        return false;
    };
    uri.scheme_str() == Some("http")
        && uri.host().is_some_and(loopback)
        && uri.port_u16().is_some_and(|p| p != 0)
        && !value.contains(['@', '#', '?', '\\'])
        && value.is_ascii()
        && value.len() <= 512
}

async fn register(
    State(service): State<Service>,
    headers: HeaderMap,
    Json(reg): Json<Registration>,
) -> Result<Response, Failure> {
    let origin = issuer(&headers)?;
    if reg.redirect_uris.is_empty() || !reg.redirect_uris.iter().all(|s| callback(s)) {
        return Err(invalid("invalid_redirect_uri"));
    }
    if reg
        .client_name
        .as_ref()
        .is_some_and(|s| s.len() > 128 || s.chars().any(char::is_control))
    {
        return Err(invalid("invalid_client_metadata"));
    }
    let mut clients = service.oauth.clients.lock().map_err(|_| unavailable())?;
    clients.retain(|_, c| c.until > now_ms());
    if clients.len() >= 512 {
        return Err(unavailable());
    }
    let id = new_id();
    let response = json!({"client_id":id,"redirect_uris":reg.redirect_uris,"token_endpoint_auth_method":"none","grant_types":["authorization_code","refresh_token"],"response_types":["code"]});
    clients.insert(
        id,
        Client {
            registration: reg,
            issuer: origin,
            until: now_ms() + 900_000,
        },
    );
    drop(clients);
    Ok((StatusCode::CREATED, Json(response)).into_response())
}

#[derive(Deserialize)]
struct Consent {
    approve: bool,
    login: Option<String>,
    client_id: String,
    redirect_uri: String,
    response_type: String,
    code_challenge_method: String,
    code_challenge: String,
    resource: Option<String>,
}
async fn consent(
    State(service): State<Service>,
    headers: HeaderMap,
    Json(form): Json<Consent>,
) -> Result<Json<Value>, Failure> {
    let origin = issuer(&headers)?;
    if !account::same_origin(&headers)
        || form.response_type != "code"
        || form.code_challenge_method != "S256"
        || !URL_SAFE_NO_PAD
            .decode(&form.code_challenge)
            .is_ok_and(|s| s.len() == 32)
        || form
            .resource
            .as_ref()
            .is_some_and(|v| *v != format!("{origin}/mcp"))
    {
        return Err(invalid("invalid_request"));
    }
    let key = account::cookie(&headers).ok_or_else(|| invalid("login_required"))?;
    let login = tokio::task::spawn_blocking(move || {
        service.server.account(|s| {
            let Session::Account { member, .. } = s.resume(digest(&key))? else {
                return Err("login".into());
            };
            s.registry.accounts.login(&member)
        })
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| invalid("login_required"))?;
    let clients = service.oauth.clients.lock().map_err(|_| unavailable())?;
    let client = clients
        .get(&form.client_id)
        .filter(|c| {
            c.until > now_ms()
                && c.issuer == origin
                && c.registration.redirect_uris.contains(&form.redirect_uri)
        })
        .ok_or_else(|| invalid("invalid_client"))?;
    if !form.approve {
        return Ok(Json(
            json!({"client":client.registration.client_name,"login":login}),
        ));
    }
    drop(clients);
    if form.login.as_ref() != Some(&login) {
        return Err(invalid("login_required"));
    }
    let mut codes = service.oauth.codes.lock().map_err(|_| unavailable())?;
    codes.retain(|_, c| c.until > now_ms());
    if codes.len() >= 512 {
        return Err(unavailable());
    }
    let code = secret();
    codes.insert(
        code.clone(),
        Code {
            client: form.client_id,
            login,
            issuer: origin,
            redirect: form.redirect_uri,
            challenge: form.code_challenge,
            until: now_ms() + 60_000,
        },
    );
    drop(codes);
    Ok(Json(json!({"code":code})))
}

#[derive(Deserialize)]
struct Exchange {
    grant_type: String,
    client_id: String,
    resource: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
}
fn redeem(service: &Service, form: &Exchange, origin: &str) -> Result<String, Failure> {
    let bad = || invalid("invalid_grant");
    let verifier = form.code_verifier.as_deref().ok_or_else(bad)?;
    if !(43..=128).contains(&verifier.len())
        || !verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    {
        return Err(bad());
    }
    let code = service
        .oauth
        .codes
        .lock()
        .map_err(|_| unavailable())?
        .remove(form.code.as_deref().ok_or_else(bad)?)
        .ok_or_else(bad)?;
    if code.until <= now_ms()
        || code.client != form.client_id
        || code.issuer != origin
        || Some(&code.redirect) != form.redirect_uri.as_ref()
        || code.challenge != URL_SAFE_NO_PAD.encode(digest(verifier))
    {
        return Err(bad());
    }
    Ok(code.login)
}

async fn token(
    State(service): State<Service>,
    headers: HeaderMap,
    Form(form): Form<Exchange>,
) -> Result<Response, Failure> {
    let origin = issuer(&headers)?;
    if form
        .resource
        .as_ref()
        .is_some_and(|s| *s != format!("{origin}/mcp"))
    {
        return Err(invalid("invalid_target"));
    }
    let login = match form.grant_type.as_str() {
        "authorization_code" => Some(redeem(&service, &form, &origin)?),
        "refresh_token" if form.refresh_token.is_some() => None,
        _ => return Err(invalid("unsupported_grant_type")),
    };
    let access = secret();
    let refresh = secret();
    let key = digest(&access);
    let next = digest(&refresh);
    let old = form.refresh_token.as_deref().map(digest);
    tokio::task::spawn_blocking(move || {
        service.server.account(|s| {
            s.change_accounts(|a| {
                let now = now_ms();
                a.connections
                    .retain(|c| now < c.issued.saturating_add(90 * 86_400_000));
                let login = if let Some(name) = login {
                    name
                } else {
                    let index = a
                        .connections
                        .iter()
                        .position(|c| {
                            c.client == form.client_id
                                && c.issuer == origin
                                && Some(c.refresh) == old
                        })
                        .ok_or("invalid_grant")?;
                    a.connections.swap_remove(index).login
                };
                a.connections.push(Connection {
                    login,
                    client: form.client_id,
                    issuer: origin,
                    access: key,
                    refresh: next,
                    issued: now,
                });
                Ok(())
            })
        })
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| invalid("invalid_grant"))?;
    Ok(([(header::CACHE_CONTROL,"no-store")],Json(json!({"access_token":access,"token_type":"Bearer","expires_in":3600,"refresh_token":refresh}))).into_response())
}
