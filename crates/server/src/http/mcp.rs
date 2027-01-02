use super::{Service, Session, State, StatusCode};
use axum::{
    Extension, Json,
    http::{HeaderMap, header::ORIGIN},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use etch_core::document::new_id;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use sha2::Sha256;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

/// One private installation key, stored alongside the persistent server profile.
pub(super) struct Links(Hmac<Sha256>);

impl Links {
    pub(super) fn open(profile: &Path) -> io::Result<Self> {
        let path = profile.join("mcp.key");
        if !path.try_exists()? {
            let mut file = tempfile::NamedTempFile::new_in(profile)?;
            file.write_all(&super::digest(&format!("{}{}", new_id(), new_id())))?;
            file.as_file().sync_all()?;
            file.persist_noclobber(&path)?;
        }
        let key: [u8; 32] = fs::read(path)?
            .try_into()
            .map_err(|_| io::Error::other("invalid mcp.key"))?;
        Hmac::new_from_slice(&key)
            .map(Self)
            .map_err(io::Error::other)
    }

    fn signature(&self, home: &str) -> Hmac<Sha256> {
        let mut mac = self.0.clone();
        mac.update(home.as_bytes());
        mac
    }

    pub(super) fn token(&self, home: &str) -> String {
        let signature = self.signature(home).finalize().into_bytes();
        format!("etch_{home}.{}", URL_SAFE_NO_PAD.encode(signature))
    }

    pub(super) fn verify(&self, token: &str) -> Option<String> {
        let (home, tag) = token.strip_prefix("etch_")?.split_once('.')?;
        let signature = URL_SAFE_NO_PAD.decode(tag).ok()?;
        self.signature(home).verify_slice(&signature).ok()?;
        Some(home.to_owned())
    }
}

pub(super) async fn message(
    State(service): State<Service>,
    Extension(ticket): Extension<Session>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Result<Response, StatusCode> {
    // Only native clients are supported. Never accept browser-originated requests.
    if !matches!(ticket, Session::Application(_)) || headers.contains_key(ORIGIN) {
        return Err(StatusCode::FORBIDDEN);
    }
    if headers.get("mcp-protocol-version").is_some_and(|version| {
        !etch_mcp::SUPPORTED
            .iter()
            .any(|supported| version == supported)
    }) || request["jsonrpc"] != "2.0"
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    if request.get("method").is_none()
        && request.get("id").is_some()
        && (request.get("result").is_some() ^ request.get("error").is_some())
    {
        return Ok(StatusCode::ACCEPTED.into_response());
    }
    tokio::task::spawn_blocking(move || {
        let client = service
            .client(ticket)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        Ok(
            etch_mcp::stateless(client, Box::new(service), &request).map_or_else(
                || StatusCode::ACCEPTED.into_response(),
                |reply| Json(reply).into_response(),
            ),
        )
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
}
