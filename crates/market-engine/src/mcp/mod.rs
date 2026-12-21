// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! MCP connection grants and opt-in terminal browser-control sessions, a
//! port of the Python Market service's `joseph/mcp/application.py`
//! connection router and `joseph/mcp/terminal.py` session routes with the
//! same bodies, status codes, messages and storage semantics.
//!
//! `GET`/`POST /v1/mcp/connections` and `DELETE
//! /v1/mcp/connections/{connection_id}` manage the persistent, revocable
//! bearer grants of [`connections::Authority`]; `GET /v1/terminal/sessions`,
//! `GET /v1/terminal/sessions/{session_id}` and `POST
//! /v1/terminal/sessions/{session_id}/actions` read and drive the ephemeral
//! in-process [`sessions::Hub`]. Every route requires an ordinary user
//! bearer token, exactly as the Python `get_principal` dependency does; MCP
//! connection credentials themselves are only ever accepted at `/mcp`.

pub mod connections;
pub mod control;
pub mod endpoint;
pub mod sessions;
pub mod verify;

use super::api::{V1, auth::Authenticated, error::V1Error};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{FromRef, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use connections::Authority;
use ring::rand::{SecureRandom, SystemRandom};
use sessions::Hub;
use std::sync::Arc;

/// Returns the MCP connection routes for a router whose state yields the
/// v1 services.
pub fn routes<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<V1>: FromRef<S>,
{
    Router::new()
        .route(
            "/v1/mcp/connections",
            get(list_connections).post(create_connection),
        )
        .route(
            "/v1/mcp/connections/{connection_id}",
            delete(revoke_connection),
        )
        .route("/v1/terminal/sessions", get(sessions))
        .route("/v1/terminal/sessions/{session_id}", get(state))
        .route("/v1/terminal/sessions/{session_id}/actions", post(action))
}

/// Returns the connection authority, or 422 `UNSUPPORTED` without a
/// database.
fn connections_host(v1: &V1) -> Result<&Arc<Authority>, V1Error> {
    v1.mcp_connections.as_ref().ok_or_else(|| {
        V1Error::unsupported("mcp connections need a database; set JOSEPH_RUST_DATABASE_URL")
    })
}

/// Returns the terminal session hub, or 422 `UNSUPPORTED` when the
/// composition root configured none.
fn sessions_host(v1: &V1) -> Result<&Arc<Hub>, V1Error> {
    v1.terminal_sessions
        .as_ref()
        .ok_or_else(|| V1Error::unsupported("terminal browser control is not configured"))
}

/// `GET /v1/mcp/connections`: the owned grants and the public endpoint URL,
/// without any existing secret.
pub async fn list_connections(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<connections::ConnectionList>, V1Error> {
    Ok(Json(connections_host(&v1)?.listing(&principal).await?))
}

/// `POST /v1/mcp/connections`: 201 with the new one-time `ConnectionGrant`.
pub async fn create_connection(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    body: Bytes,
) -> Result<Response, V1Error> {
    let request = connections::ConnectionInput::parse(&crate::scripts::models::parse_body(&body)?)?;
    let grant = connections_host(&v1)?.issue(&principal, &request).await?;
    Ok((StatusCode::CREATED, Json(grant)).into_response())
}

/// `DELETE /v1/mcp/connections/{connection_id}`: 204 after revoking the
/// owned grant; 404 when it is absent or belongs to another user.
pub async fn revoke_connection(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(connection_id): Path<String>,
) -> Result<StatusCode, V1Error> {
    connections_host(&v1)?
        .revoke(&principal, &connection_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /v1/terminal/sessions`: the browser sessions this user explicitly
/// enabled, in connection order.
pub async fn sessions(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
) -> Result<Json<sessions::SessionList>, V1Error> {
    Ok(Json(sessions_host(&v1)?.listing(&principal)))
}

/// `GET /v1/terminal/sessions/{session_id}`: the latest explicitly
/// published state of an owned browser.
pub async fn state(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(session_id): Path<String>,
) -> Result<Json<sessions::SessionState>, V1Error> {
    Ok(Json(sessions_host(&v1)?.state(&principal, &session_id)?))
}

/// `POST /v1/terminal/sessions/{session_id}/actions`: one explicit browser
/// action with bounded acknowledgment time; the browser-reported completion
/// or error, never a retry.
pub async fn action(
    State(v1): State<Arc<V1>>,
    Authenticated(principal): Authenticated,
    Path(session_id): Path<String>,
    body: Bytes,
) -> Result<Json<serde_json::Value>, V1Error> {
    let request = sessions::TerminalAction::parse(&crate::scripts::models::parse_body(&body)?)?;
    Ok(Json(
        sessions_host(&v1)?
            .execute(&principal, &session_id, &request)
            .await?,
    ))
}

/// Fills `length` random bytes from the system generator.
pub(crate) fn random_bytes(length: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; length];
    SystemRandom::new()
        .fill(&mut bytes)
        .expect("the system random number generator is available");
    bytes
}

/// Returns 16 random bytes shaped as an RFC 4122 version 4 UUID, the bytes
/// Python's `uuid.uuid4()` draws.
pub(crate) fn uuid4_bytes() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&random_bytes(16));
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

/// Returns the version 4 UUID of `bytes` in Python's dashed `str(uuid)`
/// form: 32 hexadecimal digits in five groups.
pub(crate) fn uuid4_dashed(bytes: &[u8; 16]) -> String {
    let hex = bytes
        .iter()
        .fold(String::with_capacity(32), |mut text, byte| {
            use std::fmt::Write as _;
            let _ = write!(text, "{byte:02x}");
            text
        });
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Returns the version 4 UUID of `bytes` as Python's `uuid.uuid4().hex`:
/// 32 lowercase hexadecimal digits without dashes.
pub(crate) fn uuid4_hex(bytes: &[u8; 16]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(32), |mut text, byte| {
            use std::fmt::Write as _;
            let _ = write!(text, "{byte:02x}");
            text
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shapes drawn UUIDs like Python's `uuid.uuid4`.
    #[test]
    fn draws_uuid4_like_python() {
        let bytes = uuid4_bytes();
        assert_eq!(bytes[6] & 0xf0, 0x40);
        assert_eq!(bytes[8] & 0xc0, 0x80);
        let dashed = uuid4_dashed(&bytes);
        assert_eq!(dashed.len(), 36);
        assert_eq!(dashed.matches('-').count(), 4);
        assert_eq!(uuid4_hex(&bytes).len(), 32);
        assert_ne!(uuid4_dashed(&uuid4_bytes()), dashed);
    }
}
