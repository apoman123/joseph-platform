// SPDX-License-Identifier: AGPL-3.0-only
//! Risk check results and gateway decisions.

use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::domain::wire::{i64_field, optional_string, string_field};
use crate::enums::{CheckOutcome, Decision, RiskDomain};
use crate::error::{ErrorCode, ExecutionError};

/// Default multiplier of USD-sized money limits for TWD accounts.
///
/// A sizing convention, not an exchange rate
/// (`JOSEPH_TWD_LIMIT_FACTOR` overrides it).
pub const DEFAULT_TWD_LIMIT_FACTOR: Decimal = Decimal::from_parts(30, 0, 0, false, 0);

/// The outcome of one risk check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskCheckResult {
    /// Dotted check name, e.g. `size.tick`.
    pub check: String,
    /// Risk domain.
    pub domain: RiskDomain,
    /// PASS, FAIL, WARN, SKIP or UNKNOWN.
    pub outcome: CheckOutcome,
    /// Plain-language explanation.
    pub message: String,
    /// Contract error code of a failure, if any.
    pub code: Option<ErrorCode>,
    /// Observed value as text, if reported.
    pub observed: Option<String>,
    /// Limit value as text, if reported.
    pub limit: Option<String>,
}

impl RiskCheckResult {
    /// Serializes to the contract `RiskCheckResult`.
    pub fn to_contract(&self) -> Value {
        json!({
            "check": self.check,
            "domain": self.domain.as_str(),
            "outcome": self.outcome.as_str(),
            "code": self.code.map(ErrorCode::as_str),
            "message": self.message,
            "observed": self.observed,
            "limit": self.limit,
        })
    }
}

/// A verdict of the Risk Gateway over one intent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskDecision {
    /// ALLOW, REJECT, BLOCK or PAUSE; only ALLOW authorizes.
    pub decision: Decision,
    /// Every evaluated check, in pipeline order.
    pub checks: Vec<RiskCheckResult>,
    /// Identifier of the applied risk policy.
    pub policy_version: String,
    /// Evaluation time, UTC epoch milliseconds.
    pub evaluated_at_ms: i64,
    /// Margin reservation of an allowed intent, once attached.
    pub reservation_id: Option<String>,
}

impl RiskDecision {
    /// Whether the decision is ALLOW; every other verdict denies.
    pub fn allowed(&self) -> bool {
        self.decision == Decision::Allow
    }

    /// Returns the checks with outcome FAIL or UNKNOWN, in order.
    pub fn failures(&self) -> Vec<&RiskCheckResult> {
        self.checks
            .iter()
            .filter(|c| matches!(c.outcome, CheckOutcome::Fail | CheckOutcome::Unknown))
            .collect()
    }

    /// Returns the code of the first failing check that has one, else
    /// `RISK_LIMIT`.
    pub fn primary_code(&self) -> ErrorCode {
        self.failures()
            .into_iter()
            .find_map(|c| c.code)
            .unwrap_or(ErrorCode::RiskLimit)
    }

    /// Returns a copy carrying `reservation_id`.
    #[must_use]
    pub fn with_reservation(&self, reservation_id: &str) -> Self {
        Self {
            reservation_id: Some(reservation_id.to_owned()),
            ..self.clone()
        }
    }

    /// Serializes to the contract `RiskDecision`.
    pub fn to_contract(&self) -> Value {
        json!({
            "decision": self.decision.as_str(),
            "checks": self.checks.iter().map(RiskCheckResult::to_contract).collect::<Vec<_>>(),
            "policy_version": self.policy_version,
            "evaluated_at_ms": self.evaluated_at_ms,
            "reservation_id": self.reservation_id,
        })
    }

    /// Rebuilds a decision from its stored contract form `body`; a missing
    /// or non-list `checks` gives no checks.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` when a required field is missing or invalid.
    pub fn from_contract(body: &Value) -> Result<Self, ExecutionError> {
        let mut checks = Vec::new();
        if let Some(Value::Array(raw)) = body.get("checks") {
            for c in raw {
                let field = |key: &str| {
                    c.get(key)
                        .ok_or_else(|| {
                            ExecutionError::new(ErrorCode::ValidationFailed, format!("'{key}'"))
                        })
                        .and_then(|v| string_field(v, key))
                };
                checks.push(RiskCheckResult {
                    check: field("check")?,
                    domain: field("domain")?.parse()?,
                    outcome: field("outcome")?.parse()?,
                    message: field("message")?,
                    code: optional_string(c, "code")?.map(|s| s.parse()).transpose()?,
                    observed: optional_string(c, "observed")?,
                    limit: optional_string(c, "limit")?,
                });
            }
        }
        let decision = body
            .get("decision")
            .ok_or_else(|| ExecutionError::new(ErrorCode::ValidationFailed, "'decision'"))
            .and_then(|v| string_field(v, "decision"))?
            .parse()?;
        let policy_version = body
            .get("policy_version")
            .ok_or_else(|| ExecutionError::new(ErrorCode::ValidationFailed, "'policy_version'"))
            .and_then(|v| string_field(v, "policy_version"))?;
        Ok(Self {
            decision,
            checks,
            policy_version,
            evaluated_at_ms: i64_field(body, "evaluated_at_ms")?,
            reservation_id: optional_string(body, "reservation_id")?,
        })
    }
}
