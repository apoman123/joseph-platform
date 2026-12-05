// SPDX-License-Identifier: AGPL-3.0-only
//! Strategy deployments: create, list, disable and AUTO_LIVE consent (port
//! of `oms/deployments.py`; consent itself is the core's `LiveGate`).

use std::sync::Arc;

use joseph_execution_core::domain::deployments::{Deployment, DeploymentLimits, SizingModel};
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::enums::{DeploymentMode, DeploymentState};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::oms::audit_log::{AuditEntry, AuditLog, payload};
use joseph_execution_core::oms::live::LiveGate;
use joseph_execution_core::ports::{Clock, IdGenerator, PortResult, Store};
use serde_json::{Value, json};

use crate::storage::SqlStore;

/// Deployment application service.
pub struct DeploymentService {
    /// Storage.
    store: Arc<SqlStore>,
    /// AUTO_LIVE consent gate.
    live: Arc<LiveGate<SqlStore>>,
    /// Audit writer.
    audit: AuditLog,
    /// Time source.
    clock: Arc<dyn Clock>,
    /// Id generator.
    ids: Arc<dyn IdGenerator>,
}

impl std::fmt::Debug for DeploymentService {
    /// Writes the type name only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeploymentService").finish_non_exhaustive()
    }
}

/// Returns the JSON object of `value` (empty for non-objects).
fn object(value: Value) -> serde_json::Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    }
}

impl DeploymentService {
    /// Builds the service over `store` with the consent gate `live`,
    /// auditing and stamping with `clock` and `ids`.
    pub fn new(
        store: Arc<SqlStore>,
        live: Arc<LiveGate<SqlStore>>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
    ) -> Self {
        Self {
            audit: AuditLog::new(Arc::clone(&clock), Arc::clone(&ids)),
            store,
            live,
            clock,
            ids,
        }
    }

    /// Lists the deployments of `principal`'s tenant, oldest first.
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn list(&self, principal: &Principal) -> PortResult<Vec<Deployment>> {
        self.store
            .read(|uow| uow.deployments().list(&principal.tenant_id))
    }

    /// Creates a deployment of the immutable `strategy_version_id` on
    /// `account_id` in `mode` with `limits` and `sizing`; AUTO_LIVE starts
    /// PENDING_CONSENT, the others ENABLED.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` for a mutable version id, `NOT_FOUND` for a
    /// foreign account, `TRADE_MODE_DISABLED` when the account does not
    /// permit the mode.
    pub fn create(
        &self,
        principal: &Principal,
        strategy_version_id: &str,
        account_id: &str,
        mode: DeploymentMode,
        limits: DeploymentLimits,
        sizing: SizingModel,
    ) -> PortResult<Deployment> {
        if !strategy_version_id.contains(":v") {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "strategy_version_id must be an immutable version id",
            ));
        }
        let now = self.clock.now_ms();
        let actor = principal.actor();
        self.store.transact(|uow| {
            let account = uow
                .accounts()
                .get(account_id)
                .filter(|a| a.tenant_id == principal.tenant_id)
                .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "account not found"))?;
            if mode != DeploymentMode::AutoLive && !account.modes.contains(&mode.order_mode()) {
                return Err(ExecutionError::new(
                    ErrorCode::TradeModeDisabled,
                    format!("account does not permit {}", mode.as_str()),
                ));
            }
            let deployment = Deployment {
                deployment_id: self.ids.new_id(),
                tenant_id: principal.tenant_id.clone(),
                strategy_version_id: strategy_version_id.to_owned(),
                account_id: account_id.to_owned(),
                mode,
                state: if mode == DeploymentMode::AutoLive {
                    DeploymentState::PendingConsent
                } else {
                    DeploymentState::Enabled
                },
                limits: limits.clone(),
                sizing: sizing.clone(),
                created_at_ms: now,
                updated_at_ms: now,
                live_consent: None,
            };
            uow.deployments().add(deployment.clone());
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: "deployment.created",
                    entity_type: "deployment",
                    entity_id: &deployment.deployment_id,
                    account_id: Some(account_id),
                },
                object(deployment.to_contract()),
            );
            Ok(deployment)
        })
    }

    /// Disables `deployment_id` and drops its consent.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` for a missing or foreign deployment.
    pub fn disable(&self, principal: &Principal, deployment_id: &str) -> PortResult<Deployment> {
        let now = self.clock.now_ms();
        let actor = principal.actor();
        self.store.transact(|uow| {
            let current = uow
                .deployments()
                .get(deployment_id)
                .filter(|d| d.tenant_id == principal.tenant_id)
                .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "deployment not found"))?;
            let mut updated = current.clone();
            updated.state = DeploymentState::Disabled;
            updated.live_consent = None;
            updated.updated_at_ms = now;
            uow.deployments().save(updated.clone());
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: "deployment.disabled",
                    entity_type: "deployment",
                    entity_id: deployment_id,
                    account_id: Some(&updated.account_id),
                },
                payload([("previous_state", json!(current.state.as_str()))]),
            );
            Ok(updated)
        })
    }

    /// Grants AUTO_LIVE consent on `deployment_id` (step-up `code`,
    /// `acknowledge_risk`, `duration_ms`).
    ///
    /// # Errors
    ///
    /// The refusals of `LiveGate::grant_consent` (audited).
    pub fn grant_live_consent(
        &self,
        principal: &Principal,
        deployment_id: &str,
        code: &str,
        acknowledge_risk: bool,
        duration_ms: i64,
    ) -> PortResult<Deployment> {
        self.live.grant_consent(
            principal,
            deployment_id,
            code,
            acknowledge_risk,
            duration_ms,
        )
    }
}
