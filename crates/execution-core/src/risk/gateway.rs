// SPDX-License-Identifier: AGPL-3.0-only
//! Risk Gateway: the only component that can authorize an order.
//!
//! Every check of the pipeline runs for every intent, in order and without
//! short-circuiting, so the decision records all reasons at once. The
//! decision is ALLOW only when every check returns PASS, WARN or SKIP. A
//! check that panics counts as UNKNOWN with code `INTERNAL`, and UNKNOWN
//! blocks: missing knowledge never authorizes an order (fail closed).

use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::domain::risk::{RiskCheckResult, RiskDecision};
use crate::enums::{CheckOutcome, Decision, RiskDomain};
use crate::error::ErrorCode;
use crate::risk::checks::{CheckSpec, PIPELINE};
use crate::risk::context::RiskContext;
use crate::risk::limits::POLICY_VERSION;

/// Deny-by-default pre-trade policy pipeline.
///
/// FAIL gives REJECT when the spec has `reject_on_fail`, else PAUSE when it
/// has `pause_on_fail`, else BLOCK; UNKNOWN gives BLOCK; PASS, WARN and SKIP
/// give none. The decision is the most severe candidate.
#[derive(Debug, Clone)]
pub struct RiskGateway {
    /// Checks to run, in the order their results are recorded.
    pipeline: Vec<CheckSpec>,
    /// Policy identifier recorded on every decision.
    policy_version: String,
}

impl Default for RiskGateway {
    /// Returns the gateway with the default pipeline and policy version.
    fn default() -> Self {
        Self::new(PIPELINE.to_vec(), POLICY_VERSION)
    }
}

impl RiskGateway {
    /// Returns a gateway running `pipeline` and recording `policy_version`.
    pub fn new(pipeline: Vec<CheckSpec>, policy_version: &str) -> Self {
        Self {
            pipeline,
            policy_version: policy_version.to_owned(),
        }
    }

    /// Runs every check over `ctx` and aggregates a decision timed at
    /// `ctx.now_ms`, with one result per check in pipeline order.
    pub fn evaluate(&self, ctx: &RiskContext) -> RiskDecision {
        let mut results = Vec::with_capacity(self.pipeline.len());
        let mut verdict = Decision::Allow;
        for spec in &self.pipeline {
            let result =
                catch_unwind(AssertUnwindSafe(|| (spec.check)(ctx))).unwrap_or_else(|_| {
                    RiskCheckResult {
                        check: spec.name.to_owned(),
                        domain: RiskDomain::Mode,
                        outcome: CheckOutcome::Unknown,
                        message: "Check failed to evaluate: panic".to_owned(),
                        code: Some(ErrorCode::Internal),
                        observed: None,
                        limit: None,
                    }
                });
            let candidate = match result.outcome {
                CheckOutcome::Fail if spec.reject_on_fail => Some(Decision::Reject),
                CheckOutcome::Fail if spec.pause_on_fail => Some(Decision::Pause),
                CheckOutcome::Fail | CheckOutcome::Unknown => Some(Decision::Block),
                CheckOutcome::Pass | CheckOutcome::Warn | CheckOutcome::Skip => None,
            };
            results.push(result);
            if let Some(candidate) = candidate
                && candidate.rank() > verdict.rank()
            {
                verdict = candidate;
            }
        }
        RiskDecision {
            decision: verdict,
            checks: results,
            policy_version: self.policy_version.clone(),
            evaluated_at_ms: ctx.now_ms,
            reservation_id: None,
        }
    }
}
