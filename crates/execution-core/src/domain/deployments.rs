// SPDX-License-Identifier: AGPL-3.0-only
//! Strategy deployments and scoped AUTO_LIVE consent.
//!
//! A deployment binds one immutable strategy version to one account.
//! AUTO_LIVE stays PENDING_CONSENT until a scoped, expiring consent exists;
//! consent is bound by hash to the account, venue, strategy version,
//! allowed instruments, notional and leverage caps and expiry.

use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

use crate::decimals::fmt;
use crate::domain::wire::{decimal_field, i64_field, optional_decimal, string_field};
use crate::enums::{DeploymentMode, DeploymentState};
use crate::error::{ErrorCode, ExecutionError};
use crate::ids;

/// Per-deployment limits, applied on top of the account's limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentLimits {
    /// Maximum notional per order, in the account currency.
    pub max_notional: Decimal,
    /// Maximum open positions when an order opens a new one.
    pub max_open_positions: i64,
    /// Cap on the realized loss since 00:00 UTC (positive amount).
    pub max_daily_loss: Decimal,
    /// Instrument allow-list (AUTO_LIVE trades listed ones only).
    pub allowed_instruments: Vec<String>,
    /// Leverage cap.
    pub max_leverage: Decimal,
}

impl DeploymentLimits {
    /// Serializes to the contract `DeploymentLimits`.
    pub fn to_contract(&self) -> Value {
        json!({
            "max_notional": fmt(self.max_notional),
            "max_open_positions": self.max_open_positions,
            "max_daily_loss": fmt(self.max_daily_loss),
            "allowed_instruments": self.allowed_instruments,
            "max_leverage": fmt(self.max_leverage),
        })
    }

    /// Parses contract limits from `body`.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` for a missing or invalid field.
    pub fn from_contract(body: &Value) -> Result<Self, ExecutionError> {
        let instruments = match body.get("allowed_instruments") {
            Some(Value::Array(items)) => items
                .iter()
                .map(|i| string_field(i, "allowed_instruments"))
                .collect::<Result<Vec<_>, _>>()?,
            _ => Vec::new(),
        };
        Ok(Self {
            max_notional: decimal_field(body, "max_notional")?,
            max_open_positions: i64_field(body, "max_open_positions")?,
            max_daily_loss: decimal_field(body, "max_daily_loss")?,
            allowed_instruments: instruments,
            max_leverage: decimal_field(body, "max_leverage")?,
        })
    }
}

/// How strategy signals are converted into quantities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SizingModel {
    /// `RISK_PCT` or `FIXED_QTY`.
    pub model: String,
    /// Percent of equity risked, in `(0, 5]`; required for `RISK_PCT`.
    pub risk_pct: Option<Decimal>,
    /// Fixed positive base quantity; required for `FIXED_QTY`.
    pub fixed_qty: Option<Decimal>,
}

impl SizingModel {
    /// Returns the validated sizing `model` with `risk_pct` and `fixed_qty`.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` for an unknown model or a missing or out-of-range
    /// field of the model.
    pub fn new(
        model: &str,
        risk_pct: Option<Decimal>,
        fixed_qty: Option<Decimal>,
    ) -> Result<Self, ExecutionError> {
        match model {
            "RISK_PCT" => {
                if !risk_pct.is_some_and(|p| p > Decimal::ZERO && p <= Decimal::from(5)) {
                    return Err(ExecutionError::new(
                        ErrorCode::ValidationFailed,
                        "risk_pct must be in (0, 5]",
                    ));
                }
            }
            "FIXED_QTY" => {
                if fixed_qty.is_none_or(|q| q <= Decimal::ZERO) {
                    return Err(ExecutionError::new(
                        ErrorCode::ValidationFailed,
                        "fixed_qty must be positive",
                    ));
                }
            }
            other => {
                return Err(ExecutionError::new(
                    ErrorCode::ValidationFailed,
                    format!("unknown sizing model {other}"),
                ));
            }
        }
        Ok(Self {
            model: model.to_owned(),
            risk_pct,
            fixed_qty,
        })
    }

    /// Serializes to the contract `SizingModel`.
    pub fn to_contract(&self) -> Value {
        let mut body = Map::new();
        body.insert("model".into(), json!(self.model));
        if let Some(pct) = self.risk_pct {
            body.insert("risk_pct".into(), json!(fmt(pct)));
        }
        if let Some(qty) = self.fixed_qty {
            body.insert("fixed_qty".into(), json!(fmt(qty)));
        }
        Value::Object(body)
    }

    /// Parses a contract sizing model from `body`.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` for a missing model, a bad number or a model
    /// that fails validation.
    pub fn from_contract(body: &Value) -> Result<Self, ExecutionError> {
        let model = body
            .get("model")
            .ok_or_else(|| ExecutionError::new(ErrorCode::ValidationFailed, "'model'"))
            .and_then(|v| string_field(v, "model"))?;
        Self::new(
            &model,
            optional_decimal(body, "risk_pct")?,
            optional_decimal(body, "fixed_qty")?,
        )
    }
}

/// Explicit, expiring user consent for AUTO_LIVE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveConsent {
    /// When consent was given.
    pub consented_at_ms: i64,
    /// When it lapses (expired from this instant on).
    pub expires_at_ms: i64,
    /// [`consent_scope_hash`] of the consented scope.
    pub scope_hash: String,
    /// Consenting user, as an audit actor label.
    pub actor: String,
}

impl LiveConsent {
    /// Serializes to the contract `LiveConsent`.
    pub fn to_contract(&self) -> Value {
        json!({
            "consented_at_ms": self.consented_at_ms,
            "expires_at_ms": self.expires_at_ms,
            "scope_hash": self.scope_hash,
            "actor": self.actor,
        })
    }
}

/// Hashes the AUTO_LIVE consent scope of `account_id` on `venue` for
/// `strategy_version_id` under `limits` until `expires_at_ms`, as
/// `sha256:<hex>`; allowed instruments are bound in sorted order, loss and
/// position limits are not bound.
pub fn consent_scope_hash(
    account_id: &str,
    venue: &str,
    strategy_version_id: &str,
    limits: &DeploymentLimits,
    expires_at_ms: i64,
) -> String {
    let mut instruments = limits.allowed_instruments.clone();
    instruments.sort();
    let scope = json!({
        "account_id": account_id,
        "venue": venue,
        "strategy_version_id": strategy_version_id,
        "allowed_instruments": instruments,
        "max_notional": fmt(limits.max_notional),
        "max_leverage": fmt(limits.max_leverage),
        "expires_at_ms": expires_at_ms,
    });
    format!("sha256:{}", ids::sha256_hex(&ids::canonical_json(&scope)))
}

/// A binding of one strategy version to one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployment {
    /// Identifier.
    pub deployment_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Immutable strategy version.
    pub strategy_version_id: String,
    /// Executing account.
    pub account_id: String,
    /// PAPER, SHADOW or AUTO_LIVE.
    pub mode: DeploymentMode,
    /// Lifecycle state.
    pub state: DeploymentState,
    /// Deployment limits.
    pub limits: DeploymentLimits,
    /// Sizing model.
    pub sizing: SizingModel,
    /// Creation time.
    pub created_at_ms: i64,
    /// Last change.
    pub updated_at_ms: i64,
    /// Consent for AUTO_LIVE, if given.
    pub live_consent: Option<LiveConsent>,
}

impl Deployment {
    /// Checks that AUTO_LIVE consent exists, is unexpired at `now_ms` and is
    /// in scope for the account's current `venue`.
    pub fn consent_valid(&self, venue: &str, now_ms: i64) -> bool {
        let Some(consent) = &self.live_consent else {
            return false;
        };
        if now_ms >= consent.expires_at_ms {
            return false;
        }
        consent_scope_hash(
            &self.account_id,
            venue,
            &self.strategy_version_id,
            &self.limits,
            consent.expires_at_ms,
        ) == consent.scope_hash
    }

    /// Serializes to the contract `Deployment`.
    pub fn to_contract(&self) -> Value {
        json!({
            "deployment_id": self.deployment_id,
            "tenant_id": self.tenant_id,
            "strategy_version_id": self.strategy_version_id,
            "account_id": self.account_id,
            "mode": self.mode.as_str(),
            "state": self.state.as_str(),
            "limits": self.limits.to_contract(),
            "sizing": self.sizing.to_contract(),
            "live_consent": self.live_consent.as_ref().map(LiveConsent::to_contract),
            "created_at_ms": self.created_at_ms,
            "updated_at_ms": self.updated_at_ms,
        })
    }
}
