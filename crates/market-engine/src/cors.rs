// SPDX-License-Identifier: MIT
//! Browser CORS policy of the Market service.
//!
//! The Terminal calls the Market API from another origin (`:3000` against
//! `:8000`), so a Rust Market service that replaces the Python one must
//! answer as `joseph.api.app` configures Starlette's `CORSMiddleware`:
//! the origins of `JOSEPH_CORS_ORIGINS` only (`*` allows any), no
//! credentials, the Python methods and request headers, `X-Trace-Id` and
//! `Mcp-Session-Id` exposed, and preflights answered here. A request
//! without an `Origin` header is never changed. The Rust Execution service
//! applies the same rules (`execution-engine/src/api/mod.rs`).

use axum::{
    Router,
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use std::sync::Arc;

/// Origins allowed when `JOSEPH_CORS_ORIGINS` is unset (Python's default).
pub const DEFAULT_ORIGINS: &str = "http://localhost:3000,http://127.0.0.1:3000";
/// Methods a cross-origin request may use (Python `allow_methods`).
const METHODS: &str = "GET, POST, PUT, DELETE";
/// Headers a cross-origin request may send (Python `allow_headers`).
const HEADERS: &str = "Authorization, Content-Type, Idempotency-Key, Mcp-Method, Mcp-Name, \
                       Mcp-Protocol-Version, Mcp-Session-Id, Last-Event-ID";
/// Response headers a browser script may read (Python `expose_headers`).
const EXPOSE: &str = "X-Trace-Id, Mcp-Session-Id";

/// Parses a comma-separated `JOSEPH_CORS_ORIGINS` value; `None` gives the
/// default origins and blank entries are dropped.
pub fn parse_origins(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or(DEFAULT_ORIGINS)
        .split(',')
        .map(str::trim)
        .filter(|origin| !origin.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Wraps every route of `router` in the CORS policy for `origins`.
pub fn with_cors(router: Router, origins: Vec<String>) -> Router {
    let origins: Arc<[String]> = origins.into();
    router.layer(middleware::from_fn(move |request: Request, next: Next| {
        let origins = Arc::clone(&origins);
        async move { apply(&origins, request, next).await }
    }))
}

/// Answers a preflight, or runs the request and marks an allowed origin.
async fn apply(origins: &[String], request: Request, next: Next) -> Response {
    let Some(origin) = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
    else {
        return next.run(request).await;
    };
    let allowed = origins.iter().any(|o| o == "*" || *o == origin);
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
            HeaderValue::from_static(METHODS),
        );
        headers.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(HEADERS),
        );
        headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
        return (StatusCode::OK, headers, Body::from("OK")).into_response();
    }
    let mut response = next.run(request).await;
    if allowed {
        let headers = response.headers_mut();
        if let Ok(value) = HeaderValue::from_str(&origin) {
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
        }
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static(EXPOSE),
        );
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_python_default_and_lists() {
        assert_eq!(
            parse_origins(None),
            ["http://localhost:3000", "http://127.0.0.1:3000"]
        );
        assert_eq!(
            parse_origins(Some(" https://a.example , ,https://b.example")),
            ["https://a.example", "https://b.example"]
        );
        assert!(parse_origins(Some("")).is_empty());
    }
}
