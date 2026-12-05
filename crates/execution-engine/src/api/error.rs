// SPDX-License-Identifier: AGPL-3.0-only
//! The contract `ErrorResponse` envelope and the request trace id (port of
//! `api/errors.py` and the trace middleware of `api/app.py`).

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use serde_json::{Value, json};

tokio::task_local! {
    /// Trace id of the request being handled.
    pub static TRACE: String;
}

/// Returns the trace id of the current request (`no-trace` outside one).
pub fn current_trace() -> String {
    TRACE
        .try_with(Clone::clone)
        .unwrap_or_else(|_| joseph_execution_core::oms::audit_log::NO_TRACE.to_owned())
}

/// Returns the HTTP status of the contract error `code` (Python
/// `STATUS_BY_CODE`, 400 for codes it does not list).
pub fn status_of(code: &str) -> StatusCode {
    let status = match code {
        "VALIDATION_FAILED"
        | "INVALID_TICK_SIZE"
        | "INVALID_LOT_SIZE"
        | "MIN_NOTIONAL"
        | "UNSUPPORTED_ORDER_TYPE"
        | "UNSUPPORTED" => 422,
        "NOT_FOUND" => 404,
        "UNAUTHENTICATED" => 401,
        "FORBIDDEN"
        | "AUTH_SCOPE_MISSING"
        | "STEP_UP_REQUIRED"
        | "LIVE_TRADING_DISABLED"
        | "LIVE_NOT_ARMED"
        | "TRADE_MODE_DISABLED" => 403,
        "CONFLICT"
        | "IDEMPOTENCY_CONFLICT"
        | "DUPLICATE_INTENT"
        | "ORDER_UNKNOWN"
        | "POSITION_UNKNOWN"
        | "KILL_SWITCH_ENGAGED"
        | "RISK_LIMIT"
        | "INSUFFICIENT_MARGIN" => 409,
        "PREVIEW_REQUIRED" | "PREVIEW_EXPIRED" => 400,
        "MARKET_STALE" | "MISSING_DATA" | "VENUE_UNAVAILABLE" => 503,
        "RATE_LIMITED" => 429,
        "INTERNAL" => 500,
        _ => 400,
    };
    StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST)
}

/// One field error of a validation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    /// Dotted location, such as `body.quantity_base` or `query.limit`.
    pub field: String,
    /// Pydantic-style message.
    pub message: String,
}

/// An error response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// HTTP status.
    pub status: StatusCode,
    /// Contract error code.
    pub code: String,
    /// Human message.
    pub message: String,
    /// Retry may succeed.
    pub retryable: bool,
    /// Field errors of a validation failure.
    pub field_errors: Vec<FieldError>,
}

impl ApiError {
    /// Returns the error `code` with `message` at the status of the code.
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            status: status_of(code),
            code: code.to_owned(),
            message: message.into(),
            retryable: false,
            field_errors: Vec::new(),
        }
    }

    /// Returns the 422 request-validation error with `errors`.
    pub fn validation(errors: Vec<FieldError>) -> Self {
        Self {
            field_errors: errors,
            ..Self::new("VALIDATION_FAILED", "request validation failed")
        }
    }

    /// Returns the `UNAUTHENTICATED` error with `message`.
    pub fn unauthenticated(message: &str) -> Self {
        Self::new("UNAUTHENTICATED", message)
    }

    /// Returns the opaque `INTERNAL` error.
    pub fn internal() -> Self {
        Self::new("INTERNAL", "internal error")
    }

    /// Returns the envelope body.
    pub fn body(&self) -> Value {
        envelope(
            &self.code,
            &self.message,
            self.retryable,
            &self.field_errors,
        )
    }
}

/// Builds the contract `ErrorResponse` of `code`, `message`, `retryable`
/// and `field_errors` with the current trace id.
pub fn envelope(code: &str, message: &str, retryable: bool, field_errors: &[FieldError]) -> Value {
    json!({
        "code": code,
        "message": message,
        "trace_id": current_trace(),
        "retryable": retryable,
        "field_errors": field_errors
            .iter()
            .map(|e| json!({"field": e.field, "message": e.message}))
            .collect::<Vec<_>>(),
        "source_status": null,
    })
}

impl From<ExecutionError> for ApiError {
    /// Maps a domain error by its contract code; internal errors hide
    /// their message.
    fn from(err: ExecutionError) -> Self {
        if err.code == ErrorCode::Internal {
            crate::redact::log("ERROR", &format!("internal error: {}", err.message));
            return Self::internal();
        }
        Self {
            retryable: err.retryable,
            ..Self::new(err.code.as_str(), err.message)
        }
    }
}

impl IntoResponse for ApiError {
    /// Renders the envelope with the status.
    fn into_response(self) -> Response {
        (self.status, Json(self.body())).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the status table and the envelope shape.
    #[test]
    fn maps_codes_to_statuses() {
        assert_eq!(status_of("IDEMPOTENCY_CONFLICT"), StatusCode::CONFLICT);
        assert_eq!(status_of("LIVE_TRADING_DISABLED"), StatusCode::FORBIDDEN);
        assert_eq!(status_of("MARKET_STALE"), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(status_of("SOMETHING_ELSE"), StatusCode::BAD_REQUEST);
        let body = ApiError::new("NOT_FOUND", "order not found").body();
        assert_eq!(body["trace_id"], "no-trace");
        assert_eq!(body["source_status"], Value::Null);
        assert_eq!(body["field_errors"], json!([]));
    }
}
