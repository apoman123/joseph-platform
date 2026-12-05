// SPDX-License-Identifier: AGPL-3.0-only
//! Write-authority handover report for the Python -> Rust cutover (and the
//! rollback), following the proposal's single-writer rule: pause new
//! exposure, drain the outbox, leave unknown ACKs for the new primary to
//! reconcile, then compare open orders, positions, idempotency keys and
//! the audit chain head before moving write authority.
//!
//! The report reads the shared database only; it never writes. Run it
//! against the same database before stopping the old writer and after
//! starting the new one: the two reports must agree on every count and
//! audit head.

use joseph_execution_core::domain::audit::{GENESIS_HASH, verify_chain};
use joseph_execution_core::enums::{KillSwitchScope, OrderState};
use joseph_execution_core::ports::{
    AuditRepository, OrderQuery, OrderRepository, PortResult, PositionRepository, outbox_kind,
};
use serde_json::{Value, json};

use crate::storage::SqlStore;

/// Non-terminal order states.
const OPEN_STATES: &[OrderState] = &[
    OrderState::Reserved,
    OrderState::Submitting,
    OrderState::Acknowledged,
    OrderState::PartiallyFilled,
    OrderState::CancelPending,
    OrderState::UnknownReconciling,
];

/// Builds the handover report of `store`.
///
/// `ready_to_hand_over` is true when no SUBMIT is pending in the outbox
/// and no order is RESERVED or SUBMITTING (an in-flight send could still
/// be answered to the old writer); UNKNOWN_RECONCILING orders are listed
/// for the new writer and do not block. `exposure_paused` lists, per
/// tenant with accounts, whether a GLOBAL kill switch is engaged.
///
/// # Errors
///
/// A storage failure.
pub fn report(store: &SqlStore) -> PortResult<Value> {
    store.transact_sql(|uow| {
        let counts: serde_json::Map<String, Value> = uow
            .table_counts()
            .into_iter()
            .map(|(table, count)| (table, json!(count)))
            .collect();
        let open = OrderRepository::list(
            uow,
            &OrderQuery {
                states: OPEN_STATES.to_vec(),
                limit: 1_000_000,
                ..OrderQuery::default()
            },
        );
        let mut by_state = serde_json::Map::new();
        for state in OPEN_STATES {
            let n = open.iter().filter(|o| o.state == *state).count();
            by_state.insert(state.as_str().to_owned(), json!(n));
        }
        let unknown: Vec<&str> = open
            .iter()
            .filter(|o| o.state == OrderState::UnknownReconciling)
            .map(|o| o.order_id.as_str())
            .collect();
        let in_flight = open
            .iter()
            .filter(|o| matches!(o.state, OrderState::Reserved | OrderState::Submitting))
            .count();
        let pending = uow.pending_outbox();
        let pending_submits = pending
            .iter()
            .filter(|i| i.kind == outbox_kind::SUBMIT)
            .count();
        let open_positions = PositionRepository::list(uow, None, None, false).len();
        let mut tenants: Vec<String> = uow
            .all_accounts()
            .into_iter()
            .map(|a| a.tenant_id)
            .chain(uow.audit_tenants())
            .collect();
        tenants.sort();
        tenants.dedup();
        let switches = uow.engaged_switches();
        let mut audit = serde_json::Map::new();
        let mut paused = serde_json::Map::new();
        for tenant in &tenants {
            let chain = AuditRepository::chain(uow, tenant);
            let head = chain
                .last()
                .map_or_else(|| GENESIS_HASH.to_owned(), |e| e.hash.clone());
            audit.insert(
                tenant.clone(),
                json!({"head": head, "records": chain.len(), "chain_valid": verify_chain(&chain)}),
            );
            let global = switches
                .iter()
                .any(|s| s.tenant_id == *tenant && s.scope == KillSwitchScope::Global);
            paused.insert(tenant.clone(), json!(global));
        }
        let idempotency_keys = counts.get("order_intents").cloned().unwrap_or(json!(0));
        Ok(json!({
            "tables": counts,
            "open_orders": by_state,
            "unknown_ack_orders": unknown,
            "pending_outbox": {
                "submit": pending_submits,
                "reconcile": pending.len() - pending_submits,
            },
            "open_positions": open_positions,
            "idempotency_keys": idempotency_keys,
            "audit": audit,
            "exposure_paused": paused,
            "ready_to_hand_over": pending_submits == 0 && in_flight == 0,
        }))
    })
}
