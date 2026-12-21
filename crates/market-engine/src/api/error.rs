// SPDX-License-Identifier: MIT
//! The v1 `ErrorResponse` envelope and query parsing with the Python
//! Market service's status codes, error codes and field messages.

use super::ids::uuid7;
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use joseph_market_core::MarketError;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

/// A v1 REST failure rendered as the contract `ErrorResponse`.
#[derive(Clone, Debug)]
pub struct V1Error {
    /// HTTP status of the response.
    status: StatusCode,
    /// Contract `ErrorCode`.
    code: &'static str,
    /// Plain-language, actionable message.
    message: String,
    /// Whether retrying the same request may succeed.
    retryable: bool,
    /// `(field, message)` pairs of invalid request fields.
    field_errors: Vec<(String, String)>,
    /// Diagnostics and console of a script validation or run error
    /// (Python `ScriptError`), rendered next to the usual fields.
    script: Option<Box<ScriptFailure>>,
}

/// Where a user script failed and what it printed (Python `ScriptError`).
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptFailure {
    /// `ScriptDiagnostic` objects, first problem first.
    pub diagnostics: Vec<Value>,
    /// The run's `ScriptConsole`, or null.
    pub console: Value,
}

impl V1Error {
    /// Builds an error with `status`, contract `code`, `message` and
    /// `retryable` and no field errors.
    pub fn new(
        status: StatusCode,
        code: &'static str,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retryable,
            field_errors: Vec::new(),
            script: None,
        }
    }

    /// Returns a 422 `VALIDATION_FAILED` script error with `message`, the
    /// script's `diagnostics` and the run's `console` (null when it did not
    /// run), as the Python service renders its `ScriptError`.
    pub fn script(message: impl Into<String>, diagnostics: Vec<Value>, console: Value) -> Self {
        let mut error = Self::validation(message);
        error.script = Some(Box::new(ScriptFailure {
            diagnostics,
            console,
        }));
        error
    }

    /// Returns a 422 `VALIDATION_FAILED` error with `message`.
    pub fn validation(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "VALIDATION_FAILED",
            message,
            false,
        )
    }

    /// Returns this error with the invalid request `field` and its `message`.
    #[must_use]
    pub fn with_field(mut self, field: impl Into<String>, message: impl Into<String>) -> Self {
        self.field_errors.push((field.into(), message.into()));
        self
    }

    /// Returns a 422 `UNSUPPORTED` error with `message`.
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "UNSUPPORTED",
            message,
            false,
        )
    }

    /// Returns a 409 `CONFLICT` error with `message`.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "CONFLICT", message, false)
    }

    /// Returns a 403 `FORBIDDEN` error with `message`.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "FORBIDDEN", message, false)
    }

    /// Returns a 404 `NOT_FOUND` error with `message`.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "NOT_FOUND", message, false)
    }

    /// Returns a 401 `UNAUTHENTICATED` error with `message`.
    pub fn unauthenticated(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "UNAUTHENTICATED", message, false)
    }

    /// Returns a 422 `MISSING_DATA` error with `message`.
    pub fn missing_data(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "MISSING_DATA",
            message,
            false,
        )
    }

    /// Returns the contract error code.
    pub fn code(&self) -> &'static str {
        self.code
    }

    /// Returns the invalid request fields, in report order.
    pub fn field_errors(&self) -> &[(String, String)] {
        &self.field_errors
    }

    /// Returns the plain-language message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the HTTP status.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// Returns the diagnostics and console of a script error, if this is
    /// one.
    pub fn script_failure(&self) -> Option<&ScriptFailure> {
        self.script.as_deref()
    }
}

impl From<MarketError> for V1Error {
    /// Maps `err` to the status and code of the v1 HTTP adapter.
    fn from(err: MarketError) -> Self {
        let (status, code) = market_status(&err);
        let retryable = status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS;
        Self::new(status, code, err.to_string(), retryable)
    }
}

/// Returns the v1 HTTP status and error code for `err`.
pub fn market_status(err: &MarketError) -> (StatusCode, &'static str) {
    match err {
        MarketError::InvalidRequest(_) => (StatusCode::UNPROCESSABLE_ENTITY, "VALIDATION_FAILED"),
        MarketError::NotFound(_) => (StatusCode::NOT_FOUND, "NOT_FOUND"),
        MarketError::MissingData(_) => (StatusCode::UNPROCESSABLE_ENTITY, "MISSING_DATA"),
        MarketError::RateLimited => (StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED"),
        _ => (StatusCode::SERVICE_UNAVAILABLE, "VENUE_UNAVAILABLE"),
    }
}

impl IntoResponse for V1Error {
    /// Renders the contract body and repeats its trace ID in `x-trace-id`.
    fn into_response(self) -> Response {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let trace_id = uuid7(now_ms);
        let fields: Vec<Value> = self
            .field_errors
            .iter()
            .map(|(field, message)| json!({"field": field, "message": message}))
            .collect();
        let mut body = json!({
            "code": self.code,
            "message": self.message,
            "trace_id": trace_id,
            "retryable": self.retryable,
            "field_errors": fields,
            "source_status": null,
        });
        if let Some(script) = self.script {
            body["diagnostics"] = Value::Array(script.diagnostics);
            body["console"] = script.console;
        }
        (self.status, [("x-trace-id", trace_id)], Json(body)).into_response()
    }
}

/// Answers an unknown route like the Python service's framework handler.
pub async fn not_found() -> V1Error {
    V1Error::not_found("Not Found")
}

/// Answers a known route with an unsupported method like the Python service.
pub async fn method_not_allowed() -> V1Error {
    V1Error::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "VALIDATION_FAILED",
        "Method Not Allowed",
        false,
    )
}

/// Formats `value` the way Python's `repr` quotes a string.
pub fn py_repr(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(value.len() + 2);
    out.push(quote);
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ if ch == quote => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push(quote);
    out
}

/// Query parameters with FastAPI's validation messages.
///
/// The last value of a repeated parameter wins, and every invalid field is
/// collected before the request fails.
pub struct Params {
    /// Raw `(name, value)` pairs in request order.
    pairs: Vec<(String, String)>,
    /// Field errors found so far, named `query.{name}`.
    errors: Vec<(String, String)>,
}

impl Params {
    /// Wraps the decoded query `pairs`.
    pub fn new(pairs: Vec<(String, String)>) -> Self {
        Self {
            pairs,
            errors: Vec::new(),
        }
    }

    /// Returns the last raw value of parameter `name`, if present.
    pub fn text(&self, name: &str) -> Option<String> {
        self.pairs
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    }

    /// Returns required parameter `name`, recording `Field required` when absent.
    pub fn required(&mut self, name: &str) -> Option<String> {
        let value = self.text(name);
        if value.is_none() {
            self.fail(name, "Field required");
        }
        value
    }

    /// Returns optional integer parameter `name` within the inclusive `min`
    /// and `max` bounds, recording FastAPI's message when it is invalid.
    pub fn integer(&mut self, name: &str, min: Option<i64>, max: Option<i64>) -> Option<i64> {
        let raw = self.text(name)?;
        let Ok(value) = raw.trim().parse::<i64>() else {
            self.fail(
                name,
                "Input should be a valid integer, unable to parse string as an integer",
            );
            return None;
        };
        if let Some(min) = min.filter(|min| value < *min) {
            self.fail(
                name,
                &format!("Input should be greater than or equal to {min}"),
            );
            return None;
        }
        if let Some(max) = max.filter(|max| value > *max) {
            self.fail(
                name,
                &format!("Input should be less than or equal to {max}"),
            );
            return None;
        }
        Some(value)
    }

    /// Records `message` for query field `name`.
    fn fail(&mut self, name: &str, message: &str) {
        self.errors
            .push((format!("query.{name}"), message.to_owned()));
    }

    /// Returns the FastAPI `The request is invalid.` error when any field failed.
    pub fn finish(self) -> Result<(), V1Error> {
        if self.errors.is_empty() {
            return Ok(());
        }
        let mut error = V1Error::validation("The request is invalid.");
        error.field_errors = self.errors;
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Quotes strings the way Python's `repr` does.
    #[test]
    fn quotes_like_python_repr() {
        assert_eq!(py_repr("BTC"), "'BTC'");
        assert_eq!(py_repr("it's"), "\"it's\"");
        assert_eq!(py_repr("a'\"b"), "'a\\'\"b'");
    }

    /// Collects missing, malformed and out-of-range fields in order.
    #[test]
    fn collects_fastapi_field_errors() {
        let mut params = Params::new(vec![
            ("limit".into(), "0".into()),
            ("from_ms".into(), "x".into()),
        ]);
        assert!(params.required("tf").is_none());
        assert!(params.integer("from_ms", None, None).is_none());
        assert!(params.integer("limit", Some(1), Some(5_000)).is_none());
        let err = params.finish().unwrap_err();
        assert_eq!(err.code(), "VALIDATION_FAILED");
        assert_eq!(
            err.field_errors,
            vec![
                ("query.tf".to_owned(), "Field required".to_owned()),
                (
                    "query.from_ms".to_owned(),
                    "Input should be a valid integer, unable to parse string as an integer"
                        .to_owned()
                ),
                (
                    "query.limit".to_owned(),
                    "Input should be greater than or equal to 1".to_owned()
                ),
            ]
        );
    }
}
