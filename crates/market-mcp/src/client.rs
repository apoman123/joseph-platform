// SPDX-License-Identifier: AGPL-3.0-only
//! Typed HTTP client for the Market and Execution user APIs.
//!
//! Each request carries the calling tenant's bearer token, goes to an origin
//! fixed at launch, never follows redirects and is never retried: a mutation
//! that timed out may still have been applied, so the caller reconciles.

use crate::catalog::Service;
use reqwest::{
    Client, Method, StatusCode, Url,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;
use thiserror::Error;

/// Largest upstream response body accepted, matching the Python gateway.
pub const MAX_RESPONSE_BYTES: usize = 16_000_000;
/// Longest upstream error message passed on to the agent.
const MAX_MESSAGE_CHARS: usize = 400;

/// Explains why the client could not be configured.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// An origin is not an absolute HTTP(S) URL without credentials, path,
    /// query or fragment.
    #[error("{0} origin must be an HTTP(S) URL without path, credentials, query or fragment")]
    Origin(Service),
    /// The timeout is zero.
    #[error("upstream timeout must be positive")]
    Timeout,
    /// The HTTP client could not be initialized.
    #[error("HTTP client: {0}")]
    Http(#[from] reqwest::Error),
}

/// Why one upstream request failed. Messages never contain the bearer token.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum UpstreamError {
    /// The service did not answer within the configured timeout.
    #[error("upstream request timed out")]
    Timeout,
    /// The service could not be reached or the body could not be transferred.
    #[error("upstream service unavailable")]
    Unavailable,
    /// The service answered with a redirect, which is never followed.
    #[error("upstream redirect refused")]
    Redirect,
    /// The response body exceeded [`MAX_RESPONSE_BYTES`].
    #[error("upstream response too large")]
    TooLarge,
    /// A non-204 response body was not JSON.
    #[error("upstream response is not JSON")]
    NotJson,
    /// The service answered with an HTTP error status.
    #[error("{code}: {message}")]
    Status {
        /// Numeric HTTP status.
        status: u16,
        /// API error code, or `BACKEND_ERROR` for an unstructured body.
        code: String,
        /// API explanation with any echoed credential masked.
        message: String,
        /// Seconds from a `Retry-After` header, when present.
        retry_after_s: Option<u64>,
    },
}

/// A request for one catalog operation with every argument already encoded.
#[derive(Debug)]
pub struct ApiRequest<'a> {
    /// Service whose fixed origin receives the request.
    pub service: Service,
    /// HTTP method from the contract.
    pub method: Method,
    /// Path with percent-encoded path parameters substituted.
    pub path: String,
    /// Query pairs in argument order; lists repeat their key.
    pub query: Vec<(String, String)>,
    /// Additional caller-supplied headers, never authentication headers.
    pub headers: HeaderMap,
    /// JSON body, if the operation takes one and the caller supplied it.
    pub body: Option<&'a Value>,
}

/// A successful upstream response.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiResponse {
    /// Numeric 2xx HTTP status.
    pub status: u16,
    /// Decoded JSON body, or `null` for 204.
    pub data: Value,
}

/// Reusable HTTP transport for both fixed API origins.
#[derive(Clone, Debug)]
pub struct ApiClient {
    /// Request transport with a bounded timeout and no redirects.
    http: Client,
    /// Market API origin.
    market: Url,
    /// Execution API origin.
    execution: Url,
}

impl ApiClient {
    /// Creates a client for the `market` and `execution` HTTP(S) origins with
    /// a positive per-request `timeout`. Returns a configuration error for an
    /// invalid origin or timeout.
    pub fn new(market: &str, execution: &str, timeout: Duration) -> Result<Self, ConfigError> {
        if timeout.is_zero() {
            return Err(ConfigError::Timeout);
        }
        let http = Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            market: origin(Service::Market, market)?,
            execution: origin(Service::Execution, execution)?,
        })
    }

    /// Sends `request` with the tenant's bearer `token` and returns the
    /// decoded 2xx response, or the typed reason it failed.
    pub async fn send(
        &self,
        request: ApiRequest<'_>,
        token: &str,
    ) -> Result<ApiResponse, UpstreamError> {
        let base = match request.service {
            Service::Market => &self.market,
            Service::Execution => &self.execution,
        };
        let mut url = base.clone();
        url.set_path(&request.path);
        if !request.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&request.query);
        }
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                UpstreamError::Status {
                    status: 401,
                    code: "UNAUTHENTICATED".into(),
                    message: "The bearer token is not a valid header value.".into(),
                    retry_after_s: None,
                }
            })?;
        authorization.set_sensitive(true);
        let mut builder = self
            .http
            .request(request.method, url)
            .headers(request.headers)
            .header(header::AUTHORIZATION, authorization)
            .header(header::ACCEPT, "application/json");
        if let Some(body) = request.body {
            builder = builder.json(body);
        }
        let mut response = builder.send().await.map_err(transport)?;
        let status = response.status();
        if status.is_redirection() {
            return Err(UpstreamError::Redirect);
        }
        let retry_after_s = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse().ok());
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport)? {
            if chunk.len() > MAX_RESPONSE_BYTES - bytes.len() {
                return Err(UpstreamError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        let data = if status == StatusCode::NO_CONTENT {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).map_err(|_| UpstreamError::NotJson)?
        };
        if status.is_client_error() || status.is_server_error() {
            let envelope = ErrorBody::deserialize(&data).unwrap_or_default();
            let message = envelope
                .message
                .unwrap_or_else(|| "Request rejected".into())
                .replace(token, "***");
            return Err(UpstreamError::Status {
                status: status.as_u16(),
                code: envelope.code.unwrap_or_else(|| "BACKEND_ERROR".into()),
                message: message.chars().take(MAX_MESSAGE_CHARS).collect(),
                retry_after_s,
            });
        }
        Ok(ApiResponse {
            status: status.as_u16(),
            data,
        })
    }
}

/// Validates and returns the origin `text` configured for `service`.
fn origin(service: Service, text: &str) -> Result<Url, ConfigError> {
    let url = Url::parse(text).map_err(|_| ConfigError::Origin(service))?;
    let valid = matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.path() == "/"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    if valid {
        Ok(url)
    } else {
        Err(ConfigError::Origin(service))
    }
}

/// Maps a reqwest transport `error` to a timeout or unavailability.
fn transport(error: reqwest::Error) -> UpstreamError {
    if error.is_timeout() {
        UpstreamError::Timeout
    } else {
        UpstreamError::Unavailable
    }
}

/// Returns `name` as an HTTP header name, or `None` if it is invalid.
pub fn header_name(name: &str) -> Option<HeaderName> {
    HeaderName::from_bytes(name.as_bytes()).ok()
}

/// The fields of a Joseph API error envelope that are passed on.
#[derive(Default, Deserialize)]
struct ErrorBody {
    /// Stable API error code, when present and a string.
    #[serde(default, deserialize_with = "lenient_string")]
    code: Option<String>,
    /// Explanation, when present and a string.
    #[serde(default, deserialize_with = "lenient_string")]
    message: Option<String>,
}

/// Deserializes a string field, turning any other JSON value into its text.
fn lenient_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match Value::deserialize(deserializer)? {
        Value::Null => None,
        Value::String(text) => Some(text),
        other => Some(other.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that origins with a path or credentials are refused.
    #[test]
    fn origins_are_bare() {
        assert!(origin(Service::Market, "http://127.0.0.1:8000").is_ok());
        assert!(origin(Service::Market, "http://127.0.0.1:8000/api").is_err());
        assert!(origin(Service::Market, "http://user:pw@127.0.0.1").is_err());
        assert!(origin(Service::Market, "ftp://127.0.0.1").is_err());
    }
}
