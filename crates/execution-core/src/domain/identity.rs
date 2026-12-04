// SPDX-License-Identifier: AGPL-3.0-only
//! Authenticated caller identity and the minimal signal view.

use rust_decimal::Decimal;
use serde_json::Value;

use crate::domain::wire::{i64_field, optional_decimal, string_field};
use crate::error::{ErrorCode, ExecutionError};

/// An authenticated caller; every query and mutation is tenant scoped.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Principal {
    /// Tenant the caller acts for.
    pub tenant_id: String,
    /// Acting user (or service principal) within the tenant.
    pub user_id: String,
}

impl Principal {
    /// Returns the principal of `user_id` in `tenant_id`.
    pub fn new(tenant_id: &str, user_id: &str) -> Self {
        Self {
            tenant_id: tenant_id.to_owned(),
            user_id: user_id.to_owned(),
        }
    }

    /// Returns the audit actor label, `user:<user_id>`.
    pub fn actor(&self) -> String {
        format!("user:{}", self.user_id)
    }
}

/// The fields of a contract `Signal` used to create strategy intents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalView {
    /// Signal id.
    pub signal_id: String,
    /// Tenant that owns the strategy.
    pub tenant_id: String,
    /// Immutable strategy version that emitted it.
    pub strategy_version_id: String,
    /// Canonical instrument id.
    pub instrument_id: String,
    /// `LONG` or `SHORT`.
    pub direction: String,
    /// Signal kind; only `ENTRY_CONFIRMED` creates orders.
    pub kind: String,
    /// Strategy execution mode, as the market engine sent it.
    pub mode: String,
    /// Close time of the signal bar, UTC epoch milliseconds.
    pub bar_close_ms: i64,
    /// Planned entry price, if any.
    pub entry_price: Option<Decimal>,
    /// Planned stop price, if any.
    pub stop_price: Option<Decimal>,
    /// Planned target price, if any.
    pub target_price: Option<Decimal>,
}

impl SignalView {
    /// Parses a contract `Signal` from `body`.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` (`invalid signal: ...`) when a required field is
    /// missing or a number is invalid.
    pub fn from_contract(body: &Value) -> Result<Self, ExecutionError> {
        let parse = || -> Result<Self, ExecutionError> {
            let text = |key: &str| {
                body.get(key)
                    .ok_or_else(|| {
                        ExecutionError::new(ErrorCode::ValidationFailed, format!("'{key}'"))
                    })
                    .and_then(|v| string_field(v, key))
            };
            Ok(Self {
                signal_id: text("signal_id")?,
                tenant_id: text("tenant_id")?,
                strategy_version_id: text("strategy_version_id")?,
                instrument_id: text("instrument_id")?,
                direction: text("direction")?,
                kind: text("kind")?,
                mode: text("mode")?,
                bar_close_ms: i64_field(body, "bar_close_ms")?,
                entry_price: optional_decimal(body, "entry_price")?,
                stop_price: optional_decimal(body, "stop_price")?,
                target_price: optional_decimal(body, "target_price")?,
            })
        };
        parse().map_err(|err| {
            ExecutionError::new(
                ErrorCode::ValidationFailed,
                format!("invalid signal: {}", err.message),
            )
        })
    }
}
