use super::{Service, Session, State, StatusCode};
use axum::{
    Extension, Json,
    http::{HeaderMap, header::ORIGIN},
    response::{IntoResponse, Response},
};
use serde_json::Value;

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
