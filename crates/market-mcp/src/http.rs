// SPDX-License-Identifier: MIT
//! The Streamable HTTP transport at `/mcp`.
//!
//! Every request must carry `Authorization: Bearer <token>`, and the token
//! must be a connection grant: an audience-bound, revocable HS256 JWT the
//! Market service issues ([`crate::grants`]), verified here against the
//! grant store. Ordinary Market API tokens are refused, like the Python
//! `/mcp`, which accepts only connection grants. A verified grant carries
//! the write/trade scopes of the connection and resolves to the stored
//! upstream user credential of its owner, which the server forwards to the
//! Market API; the raw MCP bearer never leaves this process. A legacy
//! session (`Mcp-Session-Id`) is bound to the fingerprint of the
//! credential that opened it, so a reconnecting client resumes its
//! session, including SSE replay with `Last-Event-ID`, while a different
//! credential is refused. Requests on protocol `2026-07-28` carry no
//! session and are independent. `Host` and `Origin` are validated against
//! allowlists to stop DNS rebinding.

use crate::{
    grants::GrantVerifier,
    server::{Credential, JosephServer, Shared, bearer},
};
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header::WWW_AUTHENTICATE},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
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
/// `options`, verifying every connection grant with `grants`; cancelling
/// `shutdown` closes every session. The public protected-resource metadata
/// the refusals reference is served beside the endpoint, like the Python
/// SDK's.
pub fn router(
    shared: Arc<Shared>,
    options: &HttpOptions,
    grants: Arc<GrantVerifier>,
    shutdown: CancellationToken,
) -> Router {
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
    let metadata_url = grants.resource_metadata_url();
    let wellknown_path = grants.wellknown_path();
    let resource = grants.resource().to_owned();
    Router::new()
        .nest_service(MCP_PATH, service)
        .route(
            &wellknown_path,
            get(move || {
                let resource = resource.clone();
                async move {
                    Json(json!({
                        "resource": resource,
                        "scopes_supported": ["read", "write", "trade"],
                        "bearer_methods_supported": ["header"],
                        "resource_name": "Joseph MCP (manual bearer grants)",
                    }))
                }
            }),
        )
        .layer(middleware::from_fn_with_state(
            Transport {
                bindings: Bindings::default(),
                grants,
                metadata_url,
            },
            authenticate,
        ))
}

/// State of the HTTP transport: the session bindings and the grant
/// verifier of the `/mcp` requests.
#[derive(Clone)]
struct Transport {
    /// Session-to-credential bindings shared by all requests.
    bindings: Bindings,
    /// Verifier of the connection grants.
    grants: Arc<GrantVerifier>,
    /// Absolute protected-resource metadata URL of the refusals.
    metadata_url: String,
}

/// Verifies the connection grant of every `/mcp` request and stores the
/// resolved identity in the request extensions; the well-known metadata
/// passes through unauthenticated, exactly like the Python SDK guards
/// only the streamable application. Requires the `read` scope and refuses
/// anything that is not a verified, unrevoked, audience-bound grant —
/// an ordinary Market API token included. The session binding of a legacy
/// session still binds to the fingerprint of the credential that opened
/// it; records new sessions and forgets deleted ones.
async fn authenticate(
    State(transport): State<Transport>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if path != MCP_PATH && !path.starts_with(&format!("{MCP_PATH}/")) {
        return next.run(request).await;
    }
    let Some(token) = bearer(request.headers()) else {
        return auth_refusal(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "Authentication required",
            &transport.metadata_url,
        );
    };
    let Some(verified) = transport.grants.verify(&token).await else {
        return auth_refusal(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "Authentication required",
            &transport.metadata_url,
        );
    };
    if !verified.scopes.iter().any(|scope| scope == "read") {
        return auth_refusal(
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            "Required scope: read",
            &transport.metadata_url,
        );
    }
    let principal: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    let session = request
        .headers()
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if let Some(id) = &session {
        let mut sessions = transport.bindings.lock();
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
    request.extensions_mut().insert(verified);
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
                let mut sessions = transport.bindings.lock();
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
            transport.bindings.lock().remove(&id);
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

/// Returns the Python SDK's bearer refusal: the JSON error body and the
/// `WWW-Authenticate` header with the resource metadata URL, as the
/// engine's `/mcp` endpoint refuses them.
fn auth_refusal(
    status: StatusCode,
    error: &str,
    description: &str,
    metadata_url: &str,
) -> Response {
    let mut response =
        Json(json!({"error": error, "error_description": description})).into_response();
    *response.status_mut() = status;
    let www_authenticate = format!(
        "Bearer error=\"{error}\", error_description=\"{description}\", resource_metadata=\"{metadata_url}\""
    );
    if let Ok(value) = HeaderValue::from_str(&www_authenticate) {
        response.headers_mut().insert(WWW_AUTHENTICATE, value);
    }
    response
}
