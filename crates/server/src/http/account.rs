use super::{Service, State, StatusCode};
use crate::{
    accounts::{LIFETIME, Role},
    team::{Session, digest},
};
use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use axum::{
    Json,
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Command {
    Status,
    Setup { login: String, password: String },
    Register { login: String, password: String },
    Login { login: String, password: String },
    Logout,
    McpLink,
    CreateTeam { name: String },
    Switch { id: String },
    Member { login: String, role: Option<Role> },
}

fn host(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::HOST)?.to_str().ok()
}

pub(super) fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return false;
    };
    let Some(host) = host(headers) else {
        return false;
    };
    origin == format!("http://{host}").as_str() || origin == format!("https://{host}").as_str()
}

pub(super) fn cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|part| part.trim().strip_prefix("etch_session=").map(str::to_owned))
}

fn login_name(login: &str) -> Result<String, String> {
    let name = login.trim().to_lowercase();
    if !(3..=48).contains(&name.chars().count())
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(
            "Логин от 3 до 48 символов. Подойдут буквы, цифры, точка, дефис и подчёркивание".into(),
        );
    }
    Ok(name)
}

fn credentials(service: &Service, command: Command) -> Result<String, String> {
    let setup = matches!(command, Command::Setup { .. });
    let (login, password) = match command {
        Command::Login { login, password } => {
            let login = login_name(&login)?;
            let saved = service
                .server
                .account(|s| Ok(s.registry.accounts.password(&login)))?;
            let denied = "Неверный логин или пароль";
            let hash = Argon2::default();
            let Some(saved) = saved else {
                hash.hash_password(password.as_bytes())
                    .map_err(|_| denied)?;
                return Err(denied.into());
            };
            let parsed = PasswordHash::new(&saved).map_err(|_| denied)?;
            hash.verify_password(password.as_bytes(), &parsed)
                .map_err(|_| denied)?;
            return service.server.account(|s| s.issue(&login, &saved));
        }
        Command::Setup { login, password } => (login, password),
        Command::Register { login, password } if service.registration => (login, password),
        _ => return Err("Регистрация недоступна".into()),
    };
    let login = login_name(&login)?;
    if password.chars().count() < 12 || password.len() > 512 {
        return Err("Пароль должен содержать не менее 12 символов и занимать до 512 байт".into());
    }
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|_| "Не удалось сохранить пароль")?
        .to_string();
    service.server.account(|s| {
        s.change_accounts(|a| a.register(&login, hash.clone(), setup))?;
        s.issue(&login, &hash)
    })
}

fn account(
    service: &Service,
    command: Command,
    previous: Option<String>,
) -> Result<(Value, Option<String>), String> {
    let key = previous.as_deref().map(digest);
    if matches!(command, Command::Logout) {
        if let Some(key) = key {
            service.server.account(|s| s.logout(&key))?;
        }
        return Ok((json!({}), Some(String::new())));
    }
    if matches!(
        command,
        Command::Login { .. } | Command::Register { .. } | Command::Setup { .. }
    ) {
        let token = credentials(service, command)?;
        if let Some(key) = key {
            service.server.account(|s| s.logout(&key))?;
        }
        return Ok((json!({}), Some(token)));
    }
    service.server.account(|s| {
        let ticket = key.map(|key| s.resume(key)).transpose();
        let member = match ticket {
            Ok(Some(Session::Account { member, .. })) => member,
            Err(ref error) if error != etch_core::team::DENIED => return Err(error.clone()),
            _ if matches!(command, Command::Status) => {
                let setup = s.registry.accounts.first();
                let registration = service.registration;
                return Ok((
                    json!({ "setup": setup, "registration": registration }),
                    None,
                ));
            }
            _ => return Err("Войди заново".into()),
        };
        let key = key.ok_or("Войди заново")?;
        match command {
            Command::Status => {
                let profile = s.registry.accounts.profile(&member)?;
                return Ok((json!({"profile":profile}), previous));
            }
            Command::McpLink => {
                let token = service.links.token(s.registry.accounts.home(&member)?);
                return Ok((json!({"token":token}), None));
            }
            Command::CreateTeam { name } => {
                let next = s.change_accounts(|a| a.team(&member, &name))?;
                s.switch(&key, &member, &next)?;
            }
            Command::Switch { id } => s.switch(&key, &member, &id)?,
            Command::Member { login, role } => {
                let login = login_name(&login)?;
                s.change_accounts(|a| a.set_member(&member, &login, role))?;
            }
            _ => return Err("Неизвестный запрос".into()),
        }
        Ok((json!({}), None))
    })
}

pub(super) async fn handle(
    State(service): State<Service>,
    headers: HeaderMap,
    Json(command): Json<Command>,
) -> Response {
    if headers.contains_key(header::ORIGIN) && !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let secure = headers
        .get(header::ORIGIN)
        .is_some_and(|s| s.as_bytes().starts_with(b"https://"));
    let token = cookie(&headers);
    let permit = if matches!(
        command,
        Command::Login { .. } | Command::Setup { .. } | Command::Register { .. }
    ) {
        let Ok(p) = Arc::clone(&service.passwords).try_acquire_owned() else {
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        };
        Some(p)
    } else {
        None
    };
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        account(&service, command, token)
    })
    .await;
    let (value, token) = match result {
        Ok(Ok(reply)) => reply,
        Ok(Err(message)) if !message.starts_with("Etch storage") => {
            return (StatusCode::BAD_REQUEST, Json(json!({"error":message}))).into_response();
        }
        _ => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let mut response = Json(value).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if let Some(token) = token {
        let age = if token.is_empty() { 0 } else { LIFETIME };
        let suffix = if secure { "; Secure" } else { "" };
        let Ok(value) = format!(
            "etch_session={token}; Path=/api; Max-Age={age}; HttpOnly; SameSite=Strict{suffix}"
        )
        .parse() else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}
