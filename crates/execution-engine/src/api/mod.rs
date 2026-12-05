// SPDX-License-Identifier: AGPL-3.0-only
//! The Axum HTTP/WS API, route for route the Python FastAPI service.
//!
//! * Bearer tokens of `JOSEPH_DEV_TOKENS` authenticate users; every
//!   authenticated request provisions the tenant's paper accounts first,
//!   like Python's `principal` dependency.
//! * `POST /internal/v1/signals` and `GET /metrics` need the service token
//!   in `X-Joseph-Service-Token`.
//! * Bodies are validated with the Pydantic rules of `api/schemas.py`
//!   ([`validate`]); every error is the contract `ErrorResponse`
//!   ([`error`]) with the request's trace id, which is also returned in
//!   `X-Trace-Id`.
//! * Handlers run the blocking core on the blocking pool with the trace id
//!   bound for audit records.

pub mod error;
mod routes;
mod stream;
pub mod validate;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::ids;
use joseph_execution_core::oms::audit_log::bind_trace_id;
use joseph_execution_core::ports::PortResult;

use crate::app::Engine;
use crate::config::Settings;
use error::{ApiError, TRACE, current_trace};

/// Shared state of every handler.
pub type AppState = Arc<Engine>;

/// Headers a CORS request may send (Python `allow_headers`).
const CORS_HEADERS: &str = "Authorization, Content-Type, Idempotency-Key, X-Trace-Id";
/// Methods a CORS request may use (Python `allow_methods`).
const CORS_METHODS: &str = "GET, POST, PUT";

/// Compares `a` and `b` in time independent of where they differ.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Returns the token of an `Authorization: Bearer <token>` `header`.
pub(crate) fn bearer(header: Option<&str>) -> Option<String> {
    let header = header?;
    let (scheme, token) = header.split_once(' ').unwrap_or((header, ""));
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_owned())
}

/// Resolves `token` to its principal in `settings`.
pub(crate) fn resolve_token(settings: &Settings, token: Option<&str>) -> Option<Principal> {
    let token = token.filter(|t| !t.is_empty())?;
    settings
        .dev_tokens
        .iter()
        .find(|(candidate, _)| constant_time_eq(candidate.as_bytes(), token.as_bytes()))
        .map(|(_, (tenant, user))| Principal::new(tenant, user))
}

/// Runs `work` on the blocking pool with the request's trace id bound.
///
/// # Errors
///
/// The error of `work`, or `INTERNAL` when it panicked.
pub(crate) async fn blocking<T, F>(work: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> PortResult<T> + Send + 'static,
{
    let trace = current_trace();
    tokio::task::spawn_blocking(move || {
        let _guard = bind_trace_id(&trace);
        work()
    })
    .await
    .map_err(|_| ApiError::internal())?
    .map_err(ApiError::from)
}

/// An authenticated user principal.
#[derive(Debug, Clone)]
pub struct Auth(pub Principal);

impl FromRequestParts<AppState> for Auth {
    type Rejection = ApiError;

    /// Resolves the bearer token and provisions the tenant's paper
    /// accounts.
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let header = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        let principal = resolve_token(&state.settings, bearer(header).as_deref())
            .ok_or_else(|| ApiError::unauthenticated("valid bearer token required"))?;
        let engine = Arc::clone(state);
        let tenant = principal.tenant_id.clone();
        blocking(move || engine.accounts.ensure_paper_account(&tenant).map(|_| ())).await?;
        Ok(Self(principal))
    }
}

/// A service-to-service caller holding the service token.
#[derive(Debug, Clone, Copy)]
pub struct Service;

impl FromRequestParts<AppState> for Service {
    type Rejection = ApiError;

    /// Checks `X-Joseph-Service-Token` in constant time.
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let provided = parts
            .headers
            .get("x-joseph-service-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        match &state.settings.service_token {
            Some(expected) if constant_time_eq(expected.as_bytes(), provided.as_bytes()) => {
                Ok(Self)
            }
            _ => Err(ApiError::unauthenticated("service token required")),
        }
    }
}

/// Checks a client trace id: 1 to 64 of `[A-Za-z0-9._:-]`.
fn valid_trace(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b))
}

/// Binds the request's trace id (the client's `X-Trace-Id` when valid,
/// else a new UUIDv7) and returns it in `X-Trace-Id`.
async fn trace(request: Request, next: Next) -> Response {
    let incoming = request
        .headers()
        .get("x-trace-id")
        .and_then(|v| v.to_str().ok())
        .filter(|t| valid_trace(t))
        .map(str::to_owned);
    let trace_id = incoming.unwrap_or_else(|| ids::uuid7(None));
    let mut response = TRACE.scope(trace_id.clone(), next.run(request)).await;
    if let Ok(value) = HeaderValue::from_str(&trace_id) {
        response.headers_mut().insert("x-trace-id", value);
    }
    response
}

/// Applies the CORS policy of the Python service: listed origins only,
/// no credentials, preflights answered here.
async fn cors(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let Some(origin) = origin else {
        return next.run(request).await;
    };
    let allowed = state
        .settings
        .cors_origins
        .iter()
        .any(|o| o == "*" || *o == origin);
    let preflight = request.method() == Method::OPTIONS
        && request
            .headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
    if preflight {
        let mut headers = HeaderMap::new();
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
        if !allowed {
            return (StatusCode::BAD_REQUEST, headers, "Disallowed CORS origin").into_response();
        }
        if let Ok(value) = HeaderValue::from_str(&origin) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static(CORS_METHODS),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(CORS_HEADERS),
        );
        headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
        return (StatusCode::OK, headers, Body::from("OK")).into_response();
    }
    let mut response = next.run(request).await;
    if allowed {
        if let Ok(value) = HeaderValue::from_str(&origin) {
            response
                .headers_mut()
                .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
        response
            .headers_mut()
            .append(header::VARY, HeaderValue::from_static("Origin"));
    }
    response
}

/// Answers unknown routes like Starlette's 404, as a contract error.
async fn not_found() -> ApiError {
    ApiError::new("NOT_FOUND", "Not Found")
}

/// Answers a known route with the wrong method (Python maps 405 to
/// `VALIDATION_FAILED`).
async fn method_not_allowed() -> ApiError {
    ApiError {
        status: StatusCode::METHOD_NOT_ALLOWED,
        ..ApiError::new("VALIDATION_FAILED", "Method Not Allowed")
    }
}

/// Builds the router of `engine` with every route and middleware.
pub fn router(engine: AppState) -> Router {
    routes::routes()
        .route("/v1/stream/user", axum::routing::get(stream::user_stream))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(Arc::clone(&engine), cors))
        .layer(middleware::from_fn(trace))
        .with_state(engine)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks bearer parsing and trace id validation.
    #[test]
    fn parses_bearer_and_trace_ids() {
        assert_eq!(bearer(Some("Bearer abc ")).as_deref(), Some("abc"));
        assert_eq!(bearer(Some("bearer abc")).as_deref(), Some("abc"));
        assert_eq!(bearer(Some("Basic abc")), None);
        assert_eq!(bearer(None), None);
        assert!(valid_trace("req-1:a.b_c"));
        assert!(!valid_trace("bad trace"));
        assert!(!valid_trace(&"x".repeat(65)));
    }

    /// Checks token resolution against the test settings.
    #[test]
    fn resolves_tokens() {
        let settings = Settings::for_tests();
        let principal = resolve_token(&settings, Some("token-tenant-a")).unwrap();
        assert_eq!(principal.tenant_id, "tenant-a");
        assert!(resolve_token(&settings, Some("nope")).is_none());
        assert!(resolve_token(&settings, Some("")).is_none());
    }
}
