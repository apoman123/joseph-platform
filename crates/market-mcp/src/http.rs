// SPDX-License-Identifier: AGPL-3.0-only
//! The Streamable HTTP transport at `/mcp`.
//!
//! Every request must carry `Authorization: Bearer <tenant token>`; the
//! token is forwarded to the Market API and never stored. A legacy session
//! (`Mcp-Session-Id`) is bound to the fingerprint of the token that opened
//! it, so a reconnecting client resumes its session, including SSE replay
//! with `Last-Event-ID`, while a different credential is refused. Requests on
//! protocol `2026-07-28` carry no session and are independent. `Host` and
//! `Origin` are validated against allowlists to stop DNS rebinding.

use crate::server::{Credential, JosephServer, Shared, bearer};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header::WWW_AUTHENTICATE},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::transport::{
    StreamableHttpServerConfig, StreamableHttpService,
    streamable_http_server::session::local::LocalSessionManager,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

/// Path of the MCP endpoint.
pub const MCP_PATH: &str = "/mcp";
/// Session header defined by the Streamable HTTP transport.
const SESSION_HEADER: &str = "mcp-session-id";
/// Idle time after which a session binding is forgotten; longer than the
/// SDK's five-minute session keep-alive, so a live session never loses it.
const BINDING_IDLE: Duration = Duration::from_secs(30 * 60);
/// Largest accepted POST body, leaving room for a two-MB tool input.
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Host and Origin allowlists for the HTTP transport.
#[derive(Clone, Debug, Default)]
pub struct HttpOptions {
    /// Allowed `Host` values in addition to the loopback names.
    pub allowed_hosts: Vec<String>,
    /// Allowed browser origins; any other present `Origin` is refused.
    pub allowed_origins: Vec<String>,
}

/// One session bound to the credential that opened it.
struct Binding {
    /// SHA-256 of the bearer token.
    principal: [u8; 32],
    /// Last request on the session.
    last_seen: Instant,
}

/// Session-to-credential bindings shared by all requests.
#[derive(Clone, Default)]
struct Bindings {
    /// Bindings keyed by session ID.
    sessions: Arc<Mutex<HashMap<String, Binding>>>,
}

/// Returns the router serving MCP at [`MCP_PATH`] over `shared` state with
/// `options`; cancelling `shutdown` closes every session.
pub fn router(shared: Arc<Shared>, options: &HttpOptions, shutdown: CancellationToken) -> Router {
    let mut hosts = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
        "[::1]".to_owned(),
    ];
    hosts.extend(options.allowed_hosts.iter().cloned());
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(hosts)
        .with_allowed_origins(options.allowed_origins.clone())
        .enforce_origin_validation()
        .with_max_request_body_bytes(MAX_BODY_BYTES)
        .with_cancellation_token(shutdown);
    let server = JosephServer::new(shared, Credential::HttpBearer);
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    Router::new()
        .nest_service(MCP_PATH, service)
        .layer(middleware::from_fn_with_state(
            Bindings::default(),
            authenticate,
        ))
}

/// Requires a bearer token on `request` and enforces its session binding
/// before passing it to `next`; records new sessions and forgets deleted ones.
async fn authenticate(State(bindings): State<Bindings>, request: Request, next: Next) -> Response {
    let Some(token) = bearer(request.headers()) else {
        let mut response = refusal(
            StatusCode::UNAUTHORIZED,
            "permission_denied",
            "Send the tenant's Market API token as Authorization: Bearer <token>.",
        );
        response.headers_mut().insert(
            WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"joseph-mcp\""),
        );
        return response;
    };
    let principal: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    let session = request
        .headers()
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if let Some(id) = &session {
        let mut sessions = bindings.lock();
        match sessions.get_mut(id) {
            Some(binding) if binding.principal == principal => binding.last_seen = Instant::now(),
            Some(_) => {
                return refusal(
                    StatusCode::FORBIDDEN,
                    "permission_denied",
                    "This session belongs to a different credential.",
                );
            }
            None => {
                return refusal(
                    StatusCode::NOT_FOUND,
                    "session_not_found",
                    "Unknown or expired session; initialize a new one.",
                );
            }
        }
    }
    let deleting = request.method() == Method::DELETE;
    let response = next.run(request).await;
    match session {
        None => {
            if let Some(id) = response
                .headers()
                .get(SESSION_HEADER)
                .and_then(|value| value.to_str().ok())
            {
                let now = Instant::now();
                let mut sessions = bindings.lock();
                sessions.retain(|_, row| now.duration_since(row.last_seen) < BINDING_IDLE);
                sessions.insert(
                    id.to_owned(),
                    Binding {
                        principal,
                        last_seen: now,
                    },
                );
            }
        }
        Some(id) if deleting && response.status().is_success() => {
            bindings.lock().remove(&id);
        }
        Some(_) => {}
    }
    response
}

impl Bindings {
    /// Locks the binding table, recovering it if a holder panicked.
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Binding>> {
        self.sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Returns a JSON error response with `status`, error `kind` and `message`.
fn refusal(status: StatusCode, kind: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"error": {"kind": kind, "message": message}})),
    )
        .into_response()
}
