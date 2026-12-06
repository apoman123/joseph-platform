// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! HTTP transport shared by the live venue adapters (port of `http.py`).
//!
//! Maps transport failures onto the OMS's safety semantics:
//!
//! * the connection could not be opened: nothing was sent,
//!   `AdapterUnavailableError`;
//! * the request may have reached the venue (timeouts, dropped
//!   connections): the outcome is unknown, `AdapterTimeoutError`, which the
//!   OMS resolves by querying the client order id and never by resending;
//! * HTTP 429 and 418 (Binance's IP ban): the venue refused without
//!   executing, `RATE_LIMITED`, and every budget of the venue's limiter
//!   pauses for `Retry-After` (or 10 s).
//!
//! Error messages name only the venue, method and path, never the query
//! string or headers, so signatures and API keys cannot leak. JSON numbers
//! keep their exact text, so no float reaches an order path.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use joseph_execution_core::ports::PortResult;
use serde_json::Value;

use crate::errors;
use crate::log;
use crate::ratelimit::WindowLimiter;

/// Pause in seconds after a 429/418 whose `Retry-After` is missing or
/// unparsable.
const DEFAULT_PENALTY_S: f64 = 10.0;
/// `User-Agent` of every venue request.
pub const USER_AGENT: &str = "joseph-execution/0.5";

/// A venue HTTP response.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    /// HTTP status.
    pub status: u16,
    /// Parsed JSON (exact numbers), the raw text as a string, or `null`
    /// for an empty body.
    pub payload: Value,
    /// Lower-cased response headers.
    pub headers: BTreeMap<String, String>,
}

/// Parses `text` as JSON with exact decimals.
///
/// # Errors
///
/// When `text` is not JSON.
pub fn parse_json(text: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(text)
}

/// Reads `Retry-After` from lower-cased `headers` in seconds: at least 1,
/// [`DEFAULT_PENALTY_S`] when absent or unparsable.
fn retry_after(headers: &BTreeMap<String, String>) -> f64 {
    headers
        .get("retry-after")
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|seconds| !seconds.is_nan())
        .map_or(DEFAULT_PENALTY_S, |seconds| seconds.max(1.0))
}

/// One request: method, path, pre-encoded query, body and headers.
#[derive(Debug, Clone, Default)]
pub struct Request<'a> {
    /// HTTP method.
    pub method: &'a str,
    /// Path starting with `/`.
    pub path: &'a str,
    /// Pre-encoded query string (sent exactly as signed).
    pub query: &'a str,
    /// Raw request body (JSON text).
    pub body: Option<&'a str>,
    /// Form fields (`application/x-www-form-urlencoded`).
    pub form: Option<&'a [(String, String)]>,
    /// Extra headers in order.
    pub headers: &'a [(&'a str, String)],
    /// Rate budget costs (default `[("weight", 1)]` when empty).
    pub costs: &'a [(&'a str, u64)],
}

/// Rate-limited HTTP client bound to one venue base URL.
pub struct VenueHttp {
    /// Venue code, used in messages.
    pub venue: String,
    /// Base URL without a trailing slash.
    pub base_url: String,
    /// Limiter every request acquires budget from.
    pub limiter: Arc<WindowLimiter>,
    /// Connection pool.
    client: reqwest::Client,
}

impl std::fmt::Debug for VenueHttp {
    /// Writes the venue and base URL, never credentials.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "VenueHttp(venue={:?}, base_url={:?})",
            self.venue, self.base_url
        )
    }
}

impl VenueHttp {
    /// Returns a client of `venue` at `base_url` limited by `limiter`, with
    /// a per-request `timeout_s` (connecting capped at 5 s).
    ///
    /// # Errors
    ///
    /// `VENUE_UNAVAILABLE` when the TLS stack cannot be initialized.
    pub fn new(
        venue: &str,
        base_url: &str,
        limiter: Arc<WindowLimiter>,
        timeout_s: f64,
    ) -> PortResult<Self> {
        let timeout = Duration::from_secs_f64(timeout_s.clamp(0.001, 3_600.0));
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout.min(Duration::from_secs(5)))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| errors::unavailable(format!("{venue} HTTP client unavailable")))?;
        Ok(Self {
            venue: venue.to_owned(),
            base_url: base_url.trim_end_matches('/').to_owned(),
            limiter,
            client,
        })
    }

    /// Sends `request` after acquiring rate budget.
    ///
    /// # Errors
    ///
    /// `RATE_LIMITED` (no budget, or the venue answered 429/418, which
    /// also pauses every budget), `AdapterUnavailableError` (connection not
    /// opened) or `AdapterTimeoutError` (outcome unknown).
    pub async fn request(&self, request: Request<'_>) -> PortResult<Response> {
        let default_costs = [("weight", 1)];
        let costs = if request.costs.is_empty() {
            &default_costs[..]
        } else {
            request.costs
        };
        self.limiter.acquire(costs).await?;
        let (method, path) = (request.method, request.path);
        let mut url = format!("{}{path}", self.base_url);
        if !request.query.is_empty() {
            url.push('?');
            url.push_str(request.query);
        }
        let verb = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|_| errors::unavailable(format!("{} bad method {method}", self.venue)))?;
        let mut builder = self.client.request(verb, url);
        for (name, value) in request.headers {
            builder = builder.header(*name, value);
        }
        if let Some(body) = request.body {
            builder = builder.body(body.to_owned());
        }
        if let Some(form) = request.form {
            builder = builder.form(form);
        }
        // Errors are rebuilt from scratch: reqwest's text names the URL,
        // which carries the signed query string.
        let reply = builder
            .send()
            .await
            .map_err(|err| self.transport_error(&err, method, path))?;
        let status = reply.status().as_u16();
        let headers: BTreeMap<String, String> = reply
            .headers()
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_lowercase(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let text = reply
            .text()
            .await
            .map_err(|err| self.transport_error(&err, method, path))?;
        let payload = if text.is_empty() {
            Value::Null
        } else {
            parse_json(&text).unwrap_or(Value::String(text))
        };
        if matches!(status, 418 | 429) {
            let pause = retry_after(&headers);
            self.limiter.penalize(pause);
            log::warn(&format!(
                "{} answered {status}; pausing requests for {pause:.0}s",
                self.venue
            ));
            return Err(errors::rate_limited(
                format!(
                    "{} rate limit hit (HTTP {status}); request not executed",
                    self.venue
                ),
                Some(pause),
            ));
        }
        Ok(Response {
            status,
            payload,
            headers,
        })
    }

    /// Maps a reqwest failure of `method` `path` onto the safety semantics.
    fn transport_error(
        &self,
        err: &reqwest::Error,
        method: &str,
        path: &str,
    ) -> joseph_execution_core::error::ExecutionError {
        if err.is_builder() {
            errors::unavailable(format!(
                "{} {method} {path} could not be built (request not sent)",
                self.venue
            ))
        } else if err.is_connect() {
            errors::unavailable(format!("{} is unreachable (request not sent)", self.venue))
        } else if err.is_timeout() {
            errors::timeout(format!(
                "{} {method} {path} timed out; outcome unknown",
                self.venue
            ))
        } else {
            let kind = if err.is_body() || err.is_decode() {
                "ReadError"
            } else {
                "TransportError"
            };
            errors::timeout(format!(
                "{} {method} {path} failed in transit ({kind}); outcome unknown",
                self.venue
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads `Retry-After` with a floor of one second and a default.
    #[test]
    fn retry_after_has_floor_and_default() {
        let mut headers = BTreeMap::new();
        assert!((retry_after(&headers) - DEFAULT_PENALTY_S).abs() < 1e-9);
        headers.insert("retry-after".to_owned(), "0.2".to_owned());
        assert!((retry_after(&headers) - 1.0).abs() < 1e-9);
        headers.insert("retry-after".to_owned(), " 7 ".to_owned());
        assert!((retry_after(&headers) - 7.0).abs() < 1e-9);
        headers.insert("retry-after".to_owned(), "soon".to_owned());
        assert!((retry_after(&headers) - DEFAULT_PENALTY_S).abs() < 1e-9);
    }
}
