// SPDX-License-Identifier: MIT
//! Blocking JSON-over-HTTP client for the tests.
//!
//! These are assertion helpers: a transport failure or a body that is not
//! JSON panics with the request and response text, which fails the test
//! like an `httpx` error fails the Python suite.

use std::time::Duration;

use reqwest::Method;
use reqwest::blocking::{Client, RequestBuilder};
use serde_json::Value;

/// Header carrying the engine-to-engine service token.
pub const SERVICE_TOKEN_HEADER: &str = "X-Joseph-Service-Token";
/// Header carrying an order submission's idempotency key.
pub const IDEMPOTENCY_HEADER: &str = "Idempotency-Key";

/// An HTTP response read in full.
#[derive(Clone, Debug)]
pub struct Reply {
    /// Request method and URL, for failure messages.
    pub request: String,
    /// HTTP status code.
    pub status: u16,
    /// Body text.
    pub text: String,
}

impl Reply {
    /// Returns the body parsed as JSON.
    ///
    /// # Panics
    ///
    /// Panics when the body is not JSON.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_else(|err| {
            panic!(
                "{} returned HTTP {} with a non-JSON body ({err}): {}",
                self.request, self.status, self.text
            )
        })
    }

    /// Returns the JSON body after asserting that the status is in `allowed`.
    ///
    /// # Panics
    ///
    /// Panics on another status or a non-JSON body.
    pub fn expect_json(&self, allowed: &[u16]) -> Value {
        assert!(
            allowed.contains(&self.status),
            "{} returned HTTP {} (wanted {allowed:?}): {}",
            self.request,
            self.status,
            self.text
        );
        self.json()
    }
}

/// A client bound to one engine and, optionally, one bearer token.
#[derive(Clone, Debug)]
pub struct Api {
    /// Shared connection pool.
    http: Client,
    /// Engine base URL, without a trailing slash.
    base: String,
    /// Bearer token, if authenticated.
    token: Option<String>,
    /// Per-request timeout.
    timeout: Duration,
}

impl Api {
    /// Returns a client for `base` that sends `token` with `timeout`.
    pub fn new(http: Client, base: &str, token: Option<&str>, timeout: Duration) -> Self {
        Self {
            http,
            base: base.trim_end_matches('/').to_owned(),
            token: token.map(str::to_owned),
            timeout,
        }
    }

    /// Returns the engine base URL.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Returns the WebSocket URL of `path` with an optional `token` query.
    pub fn ws_url(&self, path: &str, token: Option<&str>) -> String {
        let base = self.base.replacen("http", "ws", 1);
        match token {
            Some(token) => format!("{base}{path}?token={token}"),
            None => format!("{base}{path}"),
        }
    }

    /// Builds a request for `method` on `path`.
    fn builder(&self, method: Method, path: &str) -> RequestBuilder {
        let mut builder = self
            .http
            .request(method, format!("{}{path}", self.base))
            .timeout(self.timeout);
        if let Some(token) = &self.token {
            builder = builder.bearer_auth(token);
        }
        builder
    }

    /// Sends `builder` and reads the whole response.
    ///
    /// # Panics
    ///
    /// Panics on a transport error.
    fn send(&self, label: String, builder: RequestBuilder) -> Reply {
        let response = builder
            .send()
            .unwrap_or_else(|err| panic!("{label} failed: {err}"));
        let status = response.status().as_u16();
        let text = response
            .text()
            .unwrap_or_else(|err| panic!("{label}: reading the body failed: {err}"));
        Reply {
            request: label,
            status,
            text,
        }
    }

    /// Sends a request with `method`, `path`, `query`, an optional JSON
    /// `body` and extra `headers`.
    ///
    /// # Panics
    ///
    /// Panics on a transport error.
    pub fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> Reply {
        let label = format!("{method} {}{path}", self.base);
        let mut builder = self.builder(method, path);
        if !query.is_empty() {
            builder = builder.query(query);
        }
        if let Some(body) = body {
            builder = builder.json(body);
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        self.send(label, builder)
    }

    /// Sends `GET path` with `query`.
    ///
    /// # Panics
    ///
    /// Panics on a transport error.
    pub fn get(&self, path: &str, query: &[(&str, String)]) -> Reply {
        self.request(Method::GET, path, query, None, &[])
    }

    /// Sends `POST path` with the JSON `body`.
    ///
    /// # Panics
    ///
    /// Panics on a transport error.
    pub fn post(&self, path: &str, body: &Value) -> Reply {
        self.request(Method::POST, path, &[], Some(body), &[])
    }

    /// Sends `POST path` without a body.
    ///
    /// # Panics
    ///
    /// Panics on a transport error.
    pub fn post_empty(&self, path: &str) -> Reply {
        self.request(Method::POST, path, &[], None, &[])
    }

    /// Sends `POST path` with the JSON `body` and extra `headers`.
    ///
    /// # Panics
    ///
    /// Panics on a transport error.
    pub fn post_with(&self, path: &str, body: &Value, headers: &[(&str, &str)]) -> Reply {
        self.request(Method::POST, path, &[], Some(body), headers)
    }

    /// Sends `POST path` with the JSON `body` (or none) and extra
    /// `headers`; `None` on a transport error (a service that is gone).
    pub fn try_post(
        &self,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> Option<Reply> {
        let label = format!("POST {}{path}", self.base);
        let mut builder = self.builder(Method::POST, path);
        if let Some(body) = body {
            builder = builder.json(body);
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let response = builder.send().ok()?;
        let status = response.status().as_u16();
        let text = response.text().ok()?;
        Some(Reply {
            request: label,
            status,
            text,
        })
    }

    /// Sends `PUT path` with the JSON `body` and extra `headers`.
    ///
    /// # Panics
    ///
    /// Panics on a transport error.
    pub fn put_with(&self, path: &str, body: &Value, headers: &[(&str, &str)]) -> Reply {
        self.request(Method::PUT, path, &[], Some(body), headers)
    }

    /// Sends `DELETE path`.
    ///
    /// # Panics
    ///
    /// Panics on a transport error.
    pub fn delete(&self, path: &str) -> Reply {
        self.request(Method::DELETE, path, &[], None, &[])
    }
}
