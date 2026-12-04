// SPDX-License-Identifier: AGPL-3.0-only
//! Kill switch service: engages and releases switches, then runs the
//! explicitly requested cancel and flatten actions through the OMS.
//!
//! Ports Python `oms/kill_switch.py`.

use std::sync::Arc;

use rust_decimal::Decimal;
use serde_json::Value;

use crate::domain::identity::Principal;
use crate::domain::kill_switch::KillSwitch;
use crate::enums::{IntentSource, KillSwitchScope, OrderType};
use crate::error::{ErrorCode, ExecutionError};
use crate::oms::audit_log::{AuditEntry, AuditLog};
use crate::oms::service::Oms;
use crate::ports::{Clock, EventPublisher, IdGenerator, OrderQuery, PortResult, Store};

/// What one [`KillSwitchService::set`] call did besides storing the switch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KillSwitchActions {
    /// Orders whose cancellation was requested.
    pub canceled: Vec<String>,
    /// Positions a flattening intent was submitted for.
    pub flattened: Vec<String>,
    /// Actions that failed, with their error code (logged, not raised).
    pub failed: Vec<(String, ErrorCode)>,
}

/// Engages and releases kill switches.
pub struct KillSwitchService<S: Store> {
    /// Transactional storage.
    store: Arc<S>,
    /// OMS that cancels and flattens.
    oms: Arc<Oms<S>>,
    /// Audit log.
    audit: AuditLog,
    /// Event publisher.
    publisher: Arc<dyn EventPublisher>,
    /// Time source.
    clock: Arc<dyn Clock>,
}

impl<S: Store> std::fmt::Debug for KillSwitchService<S> {
    /// Writes the type name only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KillSwitchService").finish_non_exhaustive()
    }
}

/// Checks whether a position of `account_id` is flattened by `switch`;
/// strategy switches never flatten (positions are netted across
/// strategies).
fn position_in_scope(switch: &KillSwitch, account_id: &str) -> bool {
    match switch.scope {
        KillSwitchScope::Global => true,
        KillSwitchScope::Account => switch.target_id.as_deref() == Some(account_id),
        KillSwitchScope::Strategy => false,
    }
}

impl<S: Store> KillSwitchService<S> {
    /// Returns a service over `store` acting through `oms`, publishing with
    /// `publisher` and auditing with `clock` and `ids`.
    pub fn new(
        store: Arc<S>,
        oms: Arc<Oms<S>>,
        publisher: Arc<dyn EventPublisher>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
    ) -> Self {
        Self {
            audit: AuditLog::new(Arc::clone(&clock), ids),
            store,
            oms,
            publisher,
            clock,
        }
    }

    /// Lists the switches of the tenant of `principal`.
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn list(&self, principal: &Principal) -> PortResult<Vec<KillSwitch>> {
        self.store
            .read(|uow| uow.kill_switches().list(&principal.tenant_id))
    }

    /// Engages (`engage`) or releases the switch of `scope` and `target_id`
    /// for `principal` with `reason`; on engage, optionally cancels working
    /// opening orders in scope (`cancel_open_orders`) and submits a full
    /// reduce-only MARKET close with source EMERGENCY for each position in
    /// scope (`flatten_positions`, GLOBAL and ACCOUNT only). Failing
    /// actions are recorded, not raised.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` when a scoped switch has no target, `NOT_FOUND`
    /// when an ACCOUNT target is not an account of the tenant.
    #[allow(clippy::too_many_arguments)]
    pub fn set(
        &self,
        principal: &Principal,
        scope: KillSwitchScope,
        target_id: Option<&str>,
        engage: bool,
        cancel_open_orders: bool,
        flatten_positions: bool,
        reason: &str,
    ) -> PortResult<(KillSwitch, KillSwitchActions)> {
        let target = match scope {
            KillSwitchScope::Global => None,
            _ => Some(target_id.filter(|t| !t.is_empty()).ok_or_else(|| {
                ExecutionError::new(
                    ErrorCode::ValidationFailed,
                    format!("{scope} scope needs target_id"),
                )
            })?),
        };
        let now = self.clock.now_ms();
        let actor = principal.actor();
        let switch = KillSwitch {
            tenant_id: principal.tenant_id.clone(),
            scope,
            target_id: target.map(str::to_owned),
            engaged: engage,
            cancel_open_orders: engage && cancel_open_orders,
            flatten_positions: engage && flatten_positions,
            reason: reason.to_owned(),
            actor: actor.clone(),
            changed_at_ms: now,
        };
        let entity_id = format!("{scope}:{}", target.unwrap_or("*"));
        let (orders, positions) = self.store.transact(|uow| {
            if scope == KillSwitchScope::Account {
                let owned = uow
                    .accounts()
                    .get(target.unwrap_or_default())
                    .is_some_and(|a| a.tenant_id == principal.tenant_id);
                if !owned {
                    return Err(ExecutionError::new(
                        ErrorCode::NotFound,
                        "account not found",
                    ));
                }
            }
            uow.kill_switches().upsert(switch.clone());
            let body = match switch.to_contract() {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            };
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: if engage {
                        "kill_switch.engaged"
                    } else {
                        "kill_switch.released"
                    },
                    entity_type: "kill_switch",
                    entity_id: &entity_id,
                    account_id: if scope == KillSwitchScope::Account {
                        target
                    } else {
                        None
                    },
                },
                body,
            );
            let orders = if engage && cancel_open_orders {
                uow.orders()
                    .list(&OrderQuery {
                        tenant_id: Some(principal.tenant_id.clone()),
                        ..OrderQuery::default()
                    })
                    .into_iter()
                    .filter(|o| {
                        o.state.is_working()
                            && !o.reduce_only
                            && switch.applies_to(&o.account_id, o.strategy_version_id.as_deref())
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let positions = if engage && flatten_positions {
                uow.positions()
                    .list(Some(&principal.tenant_id), None, false)
                    .into_iter()
                    .filter(|p| position_in_scope(&switch, &p.account_id))
                    .collect()
            } else {
                Vec::new()
            };
            Ok((orders, positions))
        })?;
        self.publisher.publish(
            &principal.tenant_id,
            "risk.kill_switch",
            "risk",
            &switch.to_contract(),
            None,
        );
        let mut actions = KillSwitchActions::default();
        for order in orders {
            match self.oms.cancel_order(principal, &order.order_id) {
                Ok(_) => actions.canceled.push(order.order_id),
                Err(err) => actions.failed.push((order.order_id, err.code)),
            }
        }
        for pos in positions {
            let flattened = self
                .oms
                .close_request(
                    principal,
                    &pos.position_id,
                    Decimal::ONE,
                    OrderType::Market,
                    None,
                    IntentSource::Emergency,
                )
                .and_then(|request| {
                    self.oms.submit_intent(
                        principal,
                        &request,
                        &format!("kill-switch:{now}:{}", pos.position_id),
                        None,
                        None,
                    )
                });
            match flattened {
                Ok(_) => actions.flattened.push(pos.position_id),
                Err(err) => actions.failed.push((pos.position_id, err.code)),
            }
        }
        Ok((switch, actions))
    }
}
