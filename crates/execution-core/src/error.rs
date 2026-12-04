// SPDX-License-Identifier: AGPL-3.0-only
//! Execution errors carrying contract `ErrorCode` values.
//!
//! Python models the failures as an exception hierarchy
//! (`joseph_execution.domain.errors`); here one [`ExecutionError`] carries a
//! typed [`ErrorCode`] and an [`ErrorKind`] that keeps the distinctions the
//! OMS acts on (timeout versus refused-before-send versus venue rejection).

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

/// Declares a wire enum with its contract string per variant.
///
/// Generates `as_str`, `ALL`, `Display`, `FromStr` and string serde.
macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$vmeta:meta])*
                $variant:ident => $wire:literal,
            )+
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        $vis enum $name {
            $(
                $(#[$vmeta])*
                $variant,
            )+
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [$name] = &[$($name::$variant,)+];

            /// Returns the contract wire value of the variant.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $wire,)+
                }
            }
        }

        impl ::std::fmt::Display for $name {
            /// Writes the contract wire value.
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::std::str::FromStr for $name {
            /// Parse failures are `VALIDATION_FAILED` errors.
            type Err = $crate::error::ExecutionError;

            /// Parses the contract wire value; anything else is
            /// `VALIDATION_FAILED`.
            fn from_str(text: &str) -> Result<Self, Self::Err> {
                match text {
                    $($wire => Ok($name::$variant),)+
                    other => Err($crate::error::ExecutionError::new(
                        $crate::error::ErrorCode::ValidationFailed,
                        format!("{other:?} is not a valid {}", stringify!($name)),
                    )),
                }
            }
        }

        impl ::serde::Serialize for $name {
            /// Serializes as the contract wire value.
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            /// Deserializes from the contract wire value.
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = <String as ::serde::Deserialize>::deserialize(deserializer)?;
                text.parse().map_err(::serde::de::Error::custom)
            }
        }
    };
}

pub(crate) use wire_enum;

wire_enum! {
    /// Contract `ErrorCode` (`common.schema.json`).
    pub enum ErrorCode {
        /// Market data is stale or missing for the decision.
        MarketStale => "MARKET_STALE",
        /// Required data is missing.
        MissingData => "MISSING_DATA",
        /// The venue outcome of an order is unknown and being reconciled.
        OrderUnknown => "ORDER_UNKNOWN",
        /// Not enough margin or cash.
        InsufficientMargin => "INSUFFICIENT_MARGIN",
        /// A risk limit refused the order.
        RiskLimit => "RISK_LIMIT",
        /// The venue cannot be reached or trade.
        VenueUnavailable => "VENUE_UNAVAILABLE",
        /// The credentials lack a scope.
        AuthScopeMissing => "AUTH_SCOPE_MISSING",
        /// The caller is not authenticated.
        Unauthenticated => "UNAUTHENTICATED",
        /// The caller may not act on the resource.
        Forbidden => "FORBIDDEN",
        /// A step-up verification is required or failed.
        StepUpRequired => "STEP_UP_REQUIRED",
        /// A price is off the tick grid.
        InvalidTickSize => "INVALID_TICK_SIZE",
        /// A quantity is off the lot grid or out of bounds.
        InvalidLotSize => "INVALID_LOT_SIZE",
        /// The order is below the venue minimum notional.
        MinNotional => "MIN_NOTIONAL",
        /// The order mode is not enabled.
        TradeModeDisabled => "TRADE_MODE_DISABLED",
        /// The global LIVE gate is off.
        LiveTradingDisabled => "LIVE_TRADING_DISABLED",
        /// Manual LIVE orders need an armed account.
        LiveNotArmed => "LIVE_NOT_ARMED",
        /// A kill switch blocks new exposure.
        KillSwitchEngaged => "KILL_SWITCH_ENGAGED",
        /// A second intent for the same signal or strategy slot.
        DuplicateIntent => "DUPLICATE_INTENT",
        /// An idempotency key was reused with a different body.
        IdempotencyConflict => "IDEMPOTENCY_CONFLICT",
        /// A manual LIVE order needs a matching preview token.
        PreviewRequired => "PREVIEW_REQUIRED",
        /// The preview token lapsed.
        PreviewExpired => "PREVIEW_EXPIRED",
        /// Positions or orders are being reconciled.
        PositionUnknown => "POSITION_UNKNOWN",
        /// The operation is not supported.
        Unsupported => "UNSUPPORTED",
        /// The order type or time in force is not supported.
        UnsupportedOrderType => "UNSUPPORTED_ORDER_TYPE",
        /// The input is invalid.
        ValidationFailed => "VALIDATION_FAILED",
        /// The resource does not exist (or belongs to another tenant).
        NotFound => "NOT_FOUND",
        /// The resource changed or is in a conflicting state.
        Conflict => "CONFLICT",
        /// The venue or local limiter refused for rate limiting.
        RateLimited => "RATE_LIMITED",
        /// An internal failure.
        Internal => "INTERNAL",
    }
}

/// The Python exception class an [`ExecutionError`] corresponds to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    /// A plain `ExecutionError`.
    General,
    /// `InvalidTransitionError`: the state machine refused a transition.
    InvalidTransition {
        /// State the order was in.
        current: String,
        /// State that was requested.
        target: String,
    },
    /// `AdapterTimeoutError`: the venue outcome is unknown.
    AdapterTimeout,
    /// `AdapterUnavailableError`: refused before anything was sent.
    AdapterUnavailable,
    /// `RateLimitedError`: refused for rate limiting before sending.
    RateLimited {
        /// Milliseconds the venue asked to wait, if known.
        retry_after_ms: Option<u64>,
    },
    /// `MarketDataUnavailableError`: market data could not be obtained.
    MarketDataUnavailable,
    /// `VenueRejectedError` and subclasses: the venue refused the request.
    VenueRejected {
        /// Venue code.
        venue: String,
        /// The venue's own error code, if any.
        venue_code: Option<String>,
    },
}

/// An expected execution failure with a contract error code.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub struct ExecutionError {
    /// Contract error code.
    pub code: ErrorCode,
    /// Plain-language explanation.
    pub message: String,
    /// Whether retrying the same request may succeed.
    pub retryable: bool,
    /// JSON details for the response body; empty when none were given.
    pub details: BTreeMap<String, Value>,
    /// Which failure class this is.
    pub kind: ErrorKind,
}

impl fmt::Display for ExecutionError {
    /// Writes `"<code>: <message>"` like Python's `str(error)`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl ExecutionError {
    /// Returns a general, non-retryable error with `code` and `message`.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: false,
            details: BTreeMap::new(),
            kind: ErrorKind::General,
        }
    }

    /// Returns the error with `retryable` set.
    #[must_use]
    pub fn retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    /// Returns the error with `key` set to `value` in its details.
    #[must_use]
    pub fn with_detail(mut self, key: &str, value: Value) -> Self {
        self.details.insert(key.to_owned(), value);
        self
    }

    /// Returns the `CONFLICT` error of an illegal `current -> target`
    /// transition (`InvalidTransitionError`).
    pub fn invalid_transition(current: &str, target: &str) -> Self {
        Self {
            kind: ErrorKind::InvalidTransition {
                current: current.to_owned(),
                target: target.to_owned(),
            },
            ..Self::new(
                ErrorCode::Conflict,
                format!("illegal order transition {current} -> {target}"),
            )
        }
    }

    /// Returns the retryable `ORDER_UNKNOWN` timeout with `message`
    /// (`AdapterTimeoutError`).
    pub fn adapter_timeout(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::AdapterTimeout,
            ..Self::new(ErrorCode::OrderUnknown, message).retryable(true)
        }
    }

    /// Returns a refused-before-send error with `code` and `message`
    /// (`AdapterUnavailableError`).
    pub fn adapter_unavailable(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::AdapterUnavailable,
            ..Self::new(code, message)
        }
    }

    /// Returns the retryable `RATE_LIMITED` refusal with `message` and the
    /// venue's `retry_after_ms` hint (`RateLimitedError`).
    pub fn rate_limited(message: impl Into<String>, retry_after_ms: Option<u64>) -> Self {
        Self {
            kind: ErrorKind::RateLimited { retry_after_ms },
            ..Self::new(ErrorCode::RateLimited, message).retryable(true)
        }
    }

    /// Returns the retryable `MARKET_STALE` error with `message`
    /// (`MarketDataUnavailableError`).
    pub fn market_data_unavailable(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::MarketDataUnavailable,
            ..Self::new(ErrorCode::MarketStale, message).retryable(true)
        }
    }

    /// Returns a definitive venue refusal with `code`, `message`, `venue`
    /// and the venue's `venue_code` (`VenueRejectedError`).
    pub fn venue_rejected(
        code: ErrorCode,
        message: impl Into<String>,
        venue: &str,
        venue_code: Option<&str>,
    ) -> Self {
        let mut error = Self::new(code, message)
            .with_detail("venue", Value::String(venue.to_owned()))
            .with_detail(
                "venue_code",
                venue_code.map_or(Value::Null, |c| Value::String(c.to_owned())),
            );
        error.kind = ErrorKind::VenueRejected {
            venue: venue.to_owned(),
            venue_code: venue_code.map(str::to_owned),
        };
        error
    }

    /// Whether nothing reached the venue (`AdapterUnavailableError`, which
    /// includes `RateLimitedError`).
    pub fn is_unavailable(&self) -> bool {
        matches!(
            self.kind,
            ErrorKind::AdapterUnavailable | ErrorKind::RateLimited { .. }
        )
    }

    /// Whether the venue outcome is unknown (`AdapterTimeoutError`).
    pub fn is_timeout(&self) -> bool {
        self.kind == ErrorKind::AdapterTimeout
    }

    /// Returns the name of the Python exception class this error
    /// corresponds to (used in reasons such as `submit raised ...`).
    pub fn class_name(&self) -> &'static str {
        match &self.kind {
            ErrorKind::General => "ExecutionError",
            ErrorKind::InvalidTransition { .. } => "InvalidTransitionError",
            ErrorKind::AdapterTimeout => "AdapterTimeoutError",
            ErrorKind::AdapterUnavailable => "AdapterUnavailableError",
            ErrorKind::RateLimited { .. } => "RateLimitedError",
            ErrorKind::MarketDataUnavailable => "MarketDataUnavailableError",
            ErrorKind::VenueRejected { .. } => match self.code {
                ErrorCode::InsufficientMargin => "InsufficientMarginError",
                ErrorCode::AuthScopeMissing => "VenuePermissionError",
                _ => "OrderRejectedError",
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Formats like Python and classifies the subclasses.
    #[test]
    fn formats_and_classifies() {
        let error = ExecutionError::invalid_transition("FILLED", "CANCELED");
        assert_eq!(
            error.to_string(),
            "CONFLICT: illegal order transition FILLED -> CANCELED"
        );
        assert!(ExecutionError::adapter_timeout("x").is_timeout());
        assert!(ExecutionError::adapter_timeout("x").retryable);
        assert!(ExecutionError::rate_limited("x", None).is_unavailable());
        assert!(
            ExecutionError::adapter_unavailable(ErrorCode::VenueUnavailable, "x").is_unavailable()
        );
        let rejected = ExecutionError::venue_rejected(
            ErrorCode::InsufficientMargin,
            "x",
            "binance",
            Some("-2019"),
        );
        assert_eq!(rejected.details["venue"], Value::String("binance".into()));
        assert!(!rejected.retryable);
    }

    /// Round-trips every code through its wire value.
    #[test]
    fn error_codes_round_trip() {
        assert_eq!(ErrorCode::ALL.len(), 29);
        for code in ErrorCode::ALL {
            assert_eq!(code.as_str().parse::<ErrorCode>().unwrap(), *code);
        }
        assert!("NOPE".parse::<ErrorCode>().is_err());
    }
}
