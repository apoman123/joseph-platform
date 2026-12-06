// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Constructors and classifiers of the venue errors of
//! `joseph_execution.domain.errors`.
//!
//! Python raises a class per failure (`InsufficientMarginError`,
//! `OrderRejectedError`, `VenuePermissionError`, `RateLimitedError` ...);
//! the core carries the class as an [`ErrorKind`] plus the contract code, so
//! these helpers build each class and answer `isinstance` questions.

use joseph_execution_core::error::{ErrorCode, ErrorKind, ExecutionError};

/// Returns an `InsufficientMarginError` of `venue` with `message` and the
/// venue's `venue_code`.
pub fn insufficient_margin(message: &str, venue: &str, venue_code: Option<&str>) -> ExecutionError {
    ExecutionError::venue_rejected(ErrorCode::InsufficientMargin, message, venue, venue_code)
}

/// Returns an `OrderRejectedError` of `venue` with `message`, the venue's
/// `venue_code` and the contract `code` (Python's default is
/// `VALIDATION_FAILED`).
pub fn order_rejected(
    message: &str,
    venue: &str,
    venue_code: Option<&str>,
    code: ErrorCode,
) -> ExecutionError {
    ExecutionError::venue_rejected(code, message, venue, venue_code)
}

/// Returns a `VenuePermissionError` (`AUTH_SCOPE_MISSING`) of `venue` with
/// `message` and the venue's `venue_code`.
pub fn venue_permission(message: &str, venue: &str, venue_code: Option<&str>) -> ExecutionError {
    ExecutionError::venue_rejected(ErrorCode::AuthScopeMissing, message, venue, venue_code)
}

/// Returns an `AdapterUnavailableError` with `message` and Python's default
/// code `VENUE_UNAVAILABLE`.
pub fn unavailable(message: impl Into<String>) -> ExecutionError {
    ExecutionError::adapter_unavailable(ErrorCode::VenueUnavailable, message)
}

/// Returns an `AdapterTimeoutError` (outcome unknown) with `message`.
pub fn timeout(message: impl Into<String>) -> ExecutionError {
    ExecutionError::adapter_timeout(message)
}

/// Returns a `RateLimitedError` with `message` and the venue's
/// `retry_after_s` hint in seconds.
pub fn rate_limited(message: impl Into<String>, retry_after_s: Option<f64>) -> ExecutionError {
    let retry_after_ms = retry_after_s.and_then(|seconds| {
        let millis = (seconds * 1_000.0).round();
        // Saturates huge or non-finite hints instead of wrapping.
        (millis.is_finite() && millis >= 0.0).then(|| {
            if millis >= 1.0e15 {
                1_000_000_000_000_000
            } else {
                format!("{millis:.0}").parse::<u64>().unwrap_or(0)
            }
        })
    });
    ExecutionError::rate_limited(message, retry_after_ms)
}

/// Returns the error of a venue answer that the adapter cannot read
/// (Python raises a `KeyError`/`ValueError` there; the OMS treats the call
/// as failed with an unknown outcome).
pub fn bad_payload(venue: &str, what: &str) -> ExecutionError {
    ExecutionError::new(
        ErrorCode::Internal,
        format!("{venue} sent an unreadable answer: {what}"),
    )
}

/// Whether `err` is a `VenueRejectedError` (any subclass).
pub fn is_rejected(err: &ExecutionError) -> bool {
    matches!(err.kind, ErrorKind::VenueRejected { .. })
}

/// Whether `err` is a `VenuePermissionError`.
pub fn is_permission(err: &ExecutionError) -> bool {
    is_rejected(err) && err.code == ErrorCode::AuthScopeMissing
}

/// Whether `err` is an `OrderRejectedError` (a venue rejection that is
/// neither a margin nor a permission refusal).
pub fn is_order_rejected(err: &ExecutionError) -> bool {
    is_rejected(err)
        && !matches!(
            err.code,
            ErrorCode::InsufficientMargin | ErrorCode::AuthScopeMissing
        )
}

/// Whether `err` is an `OrderRejectedError` with contract `code`.
pub fn is_order_rejected_with(err: &ExecutionError, code: ErrorCode) -> bool {
    is_order_rejected(err) && err.code == code
}

/// Returns the venue's own error code carried by `err`, if any.
pub fn venue_code(err: &ExecutionError) -> Option<&str> {
    match &err.kind {
        ErrorKind::VenueRejected { venue_code, .. } => venue_code.as_deref(),
        _ => None,
    }
}

/// Formats `err` as a capability note or reject reason (`CODE: message`,
/// Python `live.reason`).
pub fn reason(err: &ExecutionError) -> String {
    format!("{}: {}", err.code, err.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Classifies the venue rejection subclasses like Python's
    /// `isinstance`.
    #[test]
    fn classifies_rejections() {
        let margin = insufficient_margin("m", "binance", Some("-2019"));
        assert!(is_rejected(&margin) && !is_order_rejected(&margin));
        let denied = venue_permission("p", "binance", None);
        assert!(is_permission(&denied) && !is_order_rejected(&denied));
        let missing = order_rejected("x", "mexc", Some("2009"), ErrorCode::NotFound);
        assert!(is_order_rejected_with(&missing, ErrorCode::NotFound));
        assert_eq!(venue_code(&missing), Some("2009"));
        assert_eq!(reason(&missing), "NOT_FOUND: x");
        assert!(!is_rejected(&unavailable("u")));
        assert_eq!(unavailable("u").code, ErrorCode::VenueUnavailable);
    }

    /// Converts retry hints to milliseconds without wrapping.
    #[test]
    fn rate_limit_hints_convert_to_millis() {
        let err = rate_limited("r", Some(1.5));
        assert_eq!(
            err.kind,
            ErrorKind::RateLimited {
                retry_after_ms: Some(1_500)
            }
        );
        let huge = rate_limited("r", Some(f64::INFINITY));
        assert_eq!(
            huge.kind,
            ErrorKind::RateLimited {
                retry_after_ms: None
            }
        );
        assert!(huge.is_unavailable() && huge.retryable);
    }
}
