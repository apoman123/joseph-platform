// SPDX-License-Identifier: AGPL-3.0-only
//! LIVE gating: step-up account arming for manual LIVE orders and scoped
//! AUTO_LIVE deployment consent.
//!
//! Ports `grant_live_consent`, `_arming_problem`, `revoke_live_consent` and
//! `_disarm` of Python `accounts/service.py` and `grant_live_consent` of
//! `oms/deployments.py`. Both fail closed: the first unmet gate refuses,
//! and every refusal of an existing account or deployment is audited
//! before it is returned.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::domain::accounts::{Account, LIVE_ARM_CEILING_MS, LIVE_ARM_DEFAULT_MS, LiveArming};
use crate::domain::deployments::{Deployment, LiveConsent, consent_scope_hash};
use crate::domain::identity::Principal;
use crate::enums::{AccountStatus, DeploymentMode, DeploymentState, OrderMode, TradingStatus};
use crate::error::{ErrorCode, ExecutionError};
use crate::oms::audit_log::{AuditEntry, AuditLog, payload};
use crate::ports::{
    AdapterResolver, Clock, IdGenerator, PortResult, StepUpVerifier, Store, UnitOfWork,
};

/// Longest AUTO_LIVE consent: 7 days.
pub const MAX_CONSENT_MS: i64 = 7 * 86_400_000;

/// Formats an arming `duration_ms` for messages: `8 hours`, `90 minutes`
/// or `1500 ms`.
pub fn duration_text(duration_ms: i64) -> String {
    if duration_ms % 3_600_000 == 0 {
        let hours = duration_ms / 3_600_000;
        return format!("{hours} hour{}", if hours == 1 { "" } else { "s" });
    }
    if duration_ms % 60_000 == 0 {
        return format!("{} minutes", duration_ms / 60_000);
    }
    format!("{duration_ms} ms")
}

/// Grants and revokes LIVE arming and AUTO_LIVE consent.
pub struct LiveGate<S: Store> {
    /// Transactional storage.
    store: Arc<S>,
    /// Adapter resolver (capabilities are negotiated in LIVE mode).
    resolver: Arc<dyn AdapterResolver>,
    /// Step-up verifier.
    step_up: Arc<dyn StepUpVerifier>,
    /// Audit log.
    audit: AuditLog,
    /// Time source.
    clock: Arc<dyn Clock>,
    /// Global LIVE gate.
    live_enabled: bool,
    /// Longest (and default) arming lifetime, capped at 24 hours.
    arm_max_ms: i64,
}

impl<S: Store> std::fmt::Debug for LiveGate<S> {
    /// Writes the gate settings.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveGate")
            .field("live_enabled", &self.live_enabled)
            .field("arm_max_ms", &self.arm_max_ms)
            .finish_non_exhaustive()
    }
}

impl<S: Store> LiveGate<S> {
    /// Returns a gate over `store` asking `resolver` for capabilities and
    /// `step_up` for codes, auditing with `clock` and `ids`; `live_enabled`
    /// is the global LIVE gate and `arm_max_ms` the longest arming (capped
    /// at 24 hours, default 8).
    pub fn new(
        store: Arc<S>,
        resolver: Arc<dyn AdapterResolver>,
        step_up: Arc<dyn StepUpVerifier>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        live_enabled: bool,
        arm_max_ms: Option<i64>,
    ) -> Self {
        Self {
            audit: AuditLog::new(Arc::clone(&clock), ids),
            store,
            resolver,
            step_up,
            clock,
            live_enabled,
            arm_max_ms: arm_max_ms
                .unwrap_or(LIVE_ARM_DEFAULT_MS)
                .min(LIVE_ARM_CEILING_MS),
        }
    }

    /// Loads `account_id` owned by the tenant of `principal`.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` for missing or foreign accounts.
    fn owned_account(&self, principal: &Principal, account_id: &str) -> PortResult<Account> {
        self.store
            .read(|uow| uow.accounts().get(account_id))?
            .filter(|a| a.tenant_id == principal.tenant_id)
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "account not found"))
    }

    /// Audits a refusal `problem` as `action` on `entity_type`
    /// `entity_id` of `account_id` for `principal`.
    ///
    /// # Errors
    ///
    /// A storage failure.
    fn audit_denied(
        &self,
        principal: &Principal,
        action: &str,
        entity_type: &str,
        entity_id: &str,
        account_id: &str,
        problem: &ExecutionError,
    ) -> PortResult<()> {
        let actor = principal.actor();
        self.store.transact(|uow| {
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action,
                    entity_type,
                    entity_id,
                    account_id: Some(account_id),
                },
                payload([
                    ("code", json!(problem.code.as_str())),
                    ("reason", json!(problem.message)),
                ]),
            );
            Ok(())
        })
    }

    /// Arms manual LIVE orders on `account_id` of `principal` for
    /// `duration_ms` (default: the maximum) after `step_up_code` and an
    /// explicit `acknowledge_risk`; replaces any current arming.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` (not audited), `TRADE_MODE_DISABLED`,
    /// `VALIDATION_FAILED`, `STEP_UP_REQUIRED` or `LIVE_TRADING_DISABLED`
    /// (audited as `live_arming.denied`).
    pub fn arm(
        &self,
        principal: &Principal,
        account_id: &str,
        step_up_code: &str,
        acknowledge_risk: bool,
        duration_ms: Option<i64>,
    ) -> PortResult<LiveArming> {
        let account = self.owned_account(principal, account_id)?;
        let duration = duration_ms.unwrap_or(self.arm_max_ms);
        if let Some(problem) = self.arming_problem(
            principal,
            &account,
            step_up_code,
            acknowledge_risk,
            duration,
        ) {
            self.audit_denied(
                principal,
                "live_arming.denied",
                "account",
                account_id,
                account_id,
                &problem,
            )?;
            return Err(problem);
        }
        let now = self.clock.now_ms();
        let actor = principal.actor();
        let arming = LiveArming::grant(&account, &actor, now, duration);
        self.store.transact(|uow| {
            let previous = uow.live_arming().get(&principal.tenant_id, account_id);
            uow.live_arming().put(arming.clone());
            let mut body = match arming.to_contract() {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            };
            body.insert("duration_ms".into(), json!(duration));
            body.insert(
                "replaced_active".into(),
                json!(previous.is_some_and(|p| p.valid_for(&account, now))),
            );
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: "live_arming.granted",
                    entity_type: "account",
                    entity_id: account_id,
                    account_id: Some(account_id),
                },
                body,
            );
            Ok(())
        })?;
        Ok(arming)
    }

    /// Finds the first reason arming `account` for `principal` with
    /// `step_up_code`, `acknowledge_risk` and `duration_ms` must be refused:
    /// not paper; acknowledged; `0 < duration <= max`; step-up verifies;
    /// global gate on; CONNECTED with LIVE among its modes; adapter
    /// AVAILABLE.
    fn arming_problem(
        &self,
        principal: &Principal,
        account: &Account,
        step_up_code: &str,
        acknowledge_risk: bool,
        duration_ms: i64,
    ) -> Option<ExecutionError> {
        if account.is_paper {
            return Some(ExecutionError::new(
                ErrorCode::TradeModeDisabled,
                "paper accounts never trade LIVE; arm a verified venue or broker account",
            ));
        }
        if !acknowledge_risk {
            return Some(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "risk acknowledgement is required",
            ));
        }
        if !(duration_ms > 0 && duration_ms <= self.arm_max_ms) {
            return Some(ExecutionError::new(
                ErrorCode::ValidationFailed,
                format!(
                    "live arming lasts at most {}",
                    duration_text(self.arm_max_ms)
                ),
            ));
        }
        if !self.step_up.verify(&principal.user_id, step_up_code) {
            return Some(ExecutionError::new(
                ErrorCode::StepUpRequired,
                "step-up verification failed",
            ));
        }
        if !self.live_enabled {
            return Some(ExecutionError::new(
                ErrorCode::LiveTradingDisabled,
                "live trading is disabled on this deployment",
            ));
        }
        if account.status != AccountStatus::Connected || !account.modes.contains(&OrderMode::Live) {
            return Some(ExecutionError::new(
                ErrorCode::TradeModeDisabled,
                format!(
                    "verify the account first: it is {} and LIVE is not enabled for it",
                    account.status
                ),
            ));
        }
        let adapter = self.resolver.resolve(account, OrderMode::Live);
        match adapter.capabilities(&account.account_id) {
            Ok(caps) if caps.status == TradingStatus::Available => None,
            Ok(caps) => Some(ExecutionError::new(
                ErrorCode::LiveTradingDisabled,
                format!("{} trading is {}", account.venue, caps.status),
            )),
            Err(err) => Some(err),
        }
    }

    /// Disarms manual LIVE orders on `account_id` of `principal`; always
    /// allowed, idempotent and audited on every call.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` for missing or foreign accounts.
    pub fn revoke_arming(&self, principal: &Principal, account_id: &str) -> PortResult<()> {
        let account = self.owned_account(principal, account_id)?;
        let actor = principal.actor();
        self.store
            .transact(|uow| self.disarm(uow, &account, &actor, "user", true))
    }

    /// Revokes the arming of `account` in `uow` as `actor` for `reason`
    /// (`user`, `verification` or `credentials_revoked`); a stored
    /// unrevoked arming is revoked even when expired. `live_arming.revoked`
    /// is audited when a valid arming was revoked, or `always`.
    ///
    /// # Errors
    ///
    /// Never for the in-memory store.
    pub fn disarm(
        &self,
        uow: &mut dyn UnitOfWork,
        account: &Account,
        actor: &str,
        reason: &str,
        always: bool,
    ) -> PortResult<()> {
        let now = self.clock.now_ms();
        let current = uow
            .live_arming()
            .get(&account.tenant_id, &account.account_id);
        let was_armed = current.as_ref().is_some_and(|a| a.valid_for(account, now));
        if let Some(arming) = current.as_ref().filter(|a| a.revoked_at_ms.is_none()) {
            uow.live_arming().put(arming.revoke(actor, now));
        }
        if !(was_armed || always) {
            return Ok(());
        }
        self.audit.record(
            uow,
            AuditEntry {
                tenant_id: &account.tenant_id,
                actor,
                action: "live_arming.revoked",
                entity_type: "account",
                entity_id: &account.account_id,
                account_id: Some(&account.account_id),
            },
            payload([
                ("reason", json!(reason)),
                ("was_armed", json!(was_armed)),
                ("expires_at_ms", json!(current.map(|a| a.expires_at_ms))),
            ]),
        );
        Ok(())
    }

    /// Grants scoped, expiring AUTO_LIVE consent on `deployment_id` of
    /// `principal` for `duration_ms` after `step_up_code` and
    /// `acknowledge_risk`; returns the deployment, ENABLED with the consent.
    ///
    /// Gates in order: AUTO_LIVE; not DISABLED/REVOKED; acknowledged;
    /// `0 < duration <= 7 days`; an instrument allow-list; step-up; global
    /// gate; account permits LIVE; adapter AVAILABLE with native stop-loss.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND`, `VALIDATION_FAILED`, `CONFLICT`, `STEP_UP_REQUIRED`,
    /// `LIVE_TRADING_DISABLED` or `UNSUPPORTED` (refusals are audited as
    /// `live_consent.denied`).
    pub fn grant_consent(
        &self,
        principal: &Principal,
        deployment_id: &str,
        step_up_code: &str,
        acknowledge_risk: bool,
        duration_ms: i64,
    ) -> PortResult<Deployment> {
        let now = self.clock.now_ms();
        let (current, account) = self.store.read(|uow| {
            let deployment = uow
                .deployments()
                .get(deployment_id)
                .filter(|d| d.tenant_id == principal.tenant_id);
            let account = deployment
                .as_ref()
                .and_then(|d| uow.accounts().get(&d.account_id));
            (deployment, account)
        })?;
        let current = current
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "deployment not found"))?;
        let account = account.ok_or_else(|| {
            ExecutionError::new(ErrorCode::Internal, "a deployment has its account")
        })?;
        let problem = self.consent_problem(
            principal,
            &current,
            &account,
            step_up_code,
            acknowledge_risk,
            duration_ms,
        );
        if let Some(problem) = problem {
            self.audit_denied(
                principal,
                "live_consent.denied",
                "deployment",
                deployment_id,
                &account.account_id,
                &problem,
            )?;
            return Err(problem);
        }
        let expires = now + duration_ms;
        let actor = principal.actor();
        let consent = LiveConsent {
            consented_at_ms: now,
            expires_at_ms: expires,
            scope_hash: consent_scope_hash(
                &current.account_id,
                &account.venue,
                &current.strategy_version_id,
                &current.limits,
                expires,
            ),
            actor: actor.clone(),
        };
        let updated = Deployment {
            state: DeploymentState::Enabled,
            live_consent: Some(consent.clone()),
            updated_at_ms: now,
            ..current
        };
        self.store.transact(|uow| {
            uow.deployments().save(updated.clone());
            let body = match consent.to_contract() {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            };
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: "live_consent.granted",
                    entity_type: "deployment",
                    entity_id: deployment_id,
                    account_id: Some(&account.account_id),
                },
                body,
            );
            Ok(())
        })?;
        Ok(updated)
    }

    /// Finds the first reason consent on `current` (of `account`) for
    /// `principal` with `step_up_code`, `acknowledge_risk` and
    /// `duration_ms` must be refused.
    fn consent_problem(
        &self,
        principal: &Principal,
        current: &Deployment,
        account: &Account,
        step_up_code: &str,
        acknowledge_risk: bool,
        duration_ms: i64,
    ) -> Option<ExecutionError> {
        let fail = |code, message: &str| Some(ExecutionError::new(code, message));
        if current.mode != DeploymentMode::AutoLive {
            return fail(
                ErrorCode::ValidationFailed,
                "consent applies to AUTO_LIVE only",
            );
        }
        if matches!(
            current.state,
            DeploymentState::Disabled | DeploymentState::Revoked
        ) {
            return fail(ErrorCode::Conflict, "deployment is disabled");
        }
        if !acknowledge_risk {
            return fail(
                ErrorCode::ValidationFailed,
                "risk acknowledgement is required",
            );
        }
        if !(duration_ms > 0 && duration_ms <= MAX_CONSENT_MS) {
            return fail(ErrorCode::ValidationFailed, "consent lasts at most 7 days");
        }
        if current.limits.allowed_instruments.is_empty() {
            return fail(
                ErrorCode::ValidationFailed,
                "AUTO_LIVE needs an instrument allow-list",
            );
        }
        if !self.step_up.verify(&principal.user_id, step_up_code) {
            return fail(ErrorCode::StepUpRequired, "step-up verification failed");
        }
        if !self.live_enabled {
            return fail(
                ErrorCode::LiveTradingDisabled,
                "live trading is disabled on this deployment",
            );
        }
        if !account.modes.contains(&OrderMode::Live) {
            return fail(
                ErrorCode::LiveTradingDisabled,
                "account is not enabled for LIVE",
            );
        }
        let adapter = self.resolver.resolve(account, OrderMode::Live);
        match adapter.capabilities(&account.account_id) {
            Ok(caps) if caps.status != TradingStatus::Available => Some(ExecutionError::new(
                ErrorCode::LiveTradingDisabled,
                format!("{} trading is {}", account.venue, caps.status),
            )),
            Ok(caps) if !caps.native_stop_loss => {
                fail(ErrorCode::Unsupported, "venue lacks native stop-loss")
            }
            Ok(_) => None,
            Err(err) => Some(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Formats durations like Python `_duration_text`.
    #[test]
    fn formats_durations() {
        assert_eq!(duration_text(8 * 3_600_000), "8 hours");
        assert_eq!(duration_text(3_600_000), "1 hour");
        assert_eq!(duration_text(90 * 60_000), "90 minutes");
        assert_eq!(duration_text(1_500), "1500 ms");
    }
}
