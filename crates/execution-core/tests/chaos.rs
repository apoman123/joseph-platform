// SPDX-License-Identifier: MIT
//! Fault injection at the domain level; port of Python
//! `tests/chaos/test_fault_injection.py`.
//!
//! The invariant under test: an uncertain submit is never sent a second
//! time unless the venue confirms that it does not have the order.

mod harness;

use std::sync::{Arc, Mutex};

use harness::{BTC, PAPER_A, build, build_with, d, limit, req, sized, tenant_a};
use joseph_execution_core::ErrorCode;
use joseph_execution_core::domain::accounts::TradingCapabilities;
use joseph_execution_core::enums::{Decision, HealthState, OrderMode, OrderState};
use joseph_execution_core::memory::{ModeResolver, SequentialIds};
use joseph_execution_core::oms::service::OmsSettings;
use joseph_execution_core::paper::{FaultPlan, PaperVenue};
use joseph_execution_core::ports::{
    Clock, PortResult, SimulatorView, Store, TradingAdapter, VenueAccountSnapshot, VenueFill,
    VenueOrderRequest, VenueOrderState, VenuePosition, VenueSubmitResult,
};
use joseph_execution_core::reconciliation::Reconciler;
use rust_decimal::Decimal;
use serde_json::Value;

/// Returns the number of fills recorded for tenant A in `h`.
fn fill_count(h: &harness::Harness) -> usize {
    h.with_uow(|uow| uow.fills().list("tenant-a", None, None, 500).len())
}

/// Reconciles a lost ACK by client id without sending twice.
#[test]
fn ack_loss_reconciles_without_duplicate_submit() {
    let h = build();
    h.paper.faults(|f| f.drop_ack_next = 1);
    let order = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    assert_eq!(order.state, OrderState::UnknownReconciling);
    let blocked = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k2", None, None)
        .unwrap();
    assert_eq!(blocked.decision.primary_code(), ErrorCode::PositionUnknown);
    h.clock.advance(5_000);
    h.oms.dispatch_pending(50).unwrap();
    assert_eq!(
        h.oms.get_order(&tenant_a(), &order.order_id).unwrap().state,
        OrderState::Filled
    );
    assert_eq!(h.paper.submit_calls(), 1);
    assert_eq!(fill_count(&h), 1);
    assert_eq!(h.metrics.count("order_unknown_total"), 1);
}

/// Resubmits once when the venue confirms it never received the order.
#[test]
fn timeout_before_acceptance_resubmits_once() {
    let h = build();
    h.paper.faults(|f| f.timeout_before_next = 1);
    let order = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    assert_eq!(order.state, OrderState::UnknownReconciling);
    h.clock.advance(5_000);
    h.oms.dispatch_pending(50).unwrap();
    let last = h.oms.get_order(&tenant_a(), &order.order_id).unwrap();
    assert_eq!(last.state, OrderState::Filled);
    assert_eq!(last.submit_attempts, 2);
    assert_eq!(h.paper.submit_calls(), 2);
    assert_eq!(fill_count(&h), 1);
}

/// Flags manual intervention when the venue cannot be queried by id.
#[test]
fn no_query_capability_requires_manual_intervention() {
    let h = build();
    h.paper.faults(|f| {
        f.drop_ack_next = 1;
        f.query_by_client_id = false;
    });
    let order = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    for _ in 0..3 {
        h.clock.advance(60_000);
        h.oms.dispatch_pending(50).unwrap();
    }
    let last = h.oms.get_order(&tenant_a(), &order.order_id).unwrap();
    assert_eq!(last.state, OrderState::UnknownReconciling);
    assert!(last.manual_intervention);
    assert_eq!(h.paper.submit_calls(), 1);
}

/// Backs off failing venue queries, then escalates to manual handling.
#[test]
fn failing_queries_back_off_then_escalate() {
    let h = build();
    h.paper.faults(|f| {
        f.drop_ack_next = 1;
        f.query_fails_next = 100;
    });
    let order = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    for _ in 0..12 {
        h.clock.advance(600_000);
        h.oms.dispatch_pending(50).unwrap();
    }
    let last = h.oms.get_order(&tenant_a(), &order.order_id).unwrap();
    assert!(last.manual_intervention);
    assert_eq!(h.paper.submit_calls(), 1);
}

/// Recovers an order a crashed worker left SUBMITTING.
#[test]
fn worker_crash_after_marking_submitting_is_recovered() {
    let settings = OmsSettings {
        inline_dispatch: false,
        ..OmsSettings::default()
    };
    let h = build_with(settings, d("100000"));
    let order = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    assert_eq!(order.state, OrderState::Reserved);
    let now = h.clock.now_ms();
    h.store
        .transact(|uow| {
            let mut stored = uow.orders().get(&order.order_id).expect("order exists");
            let version = stored.version;
            stored.transition(OrderState::Submitting, now, None)?;
            uow.orders().save(&stored, version)
        })
        .unwrap();
    h.oms.dispatch_pending(50).unwrap();
    assert_eq!(
        h.oms.get_order(&tenant_a(), &order.order_id).unwrap().state,
        OrderState::UnknownReconciling
    );
    h.clock.advance(5_000);
    h.oms.dispatch_pending(50).unwrap();
    assert_eq!(
        h.oms.get_order(&tenant_a(), &order.order_id).unwrap().state,
        OrderState::Filled
    );
    assert_eq!(h.paper.submit_calls(), 1);
}

/// Applies duplicated and reversed stream events exactly once.
#[test]
fn duplicate_and_reordered_events_apply_once() {
    let h = build();
    h.paper.faults(|f| {
        *f = FaultPlan {
            duplicate_events: true,
            reverse_events: true,
            ..FaultPlan::default()
        }
    });
    let resting = h
        .oms
        .submit_intent(
            &tenant_a(),
            &sized(limit("94000"), "0.020"),
            "k",
            None,
            None,
        )
        .unwrap();
    for _ in 0..3 {
        h.set_mark(BTC, "93500");
        h.pump();
    }
    let order = h
        .oms
        .get_order(&tenant_a(), &resting.orders[0].order_id)
        .unwrap();
    assert_eq!(order.state, OrderState::Filled);
    assert_eq!(order.filled_base, d("0.02"));
    let total: Decimal = h.with_uow(|uow| {
        uow.fills()
            .list("tenant-a", None, None, 500)
            .iter()
            .map(|f| f.quantity_base)
            .sum()
    });
    assert_eq!(total, d("0.02"));
    let positions = h.oms.list_positions(&tenant_a(), None).unwrap();
    assert_eq!(positions[0]["quantity_base"], Value::from("0.02"));
}

/// Recovers fills from status reports when fill events are dropped.
#[test]
fn dropped_fill_events_are_recovered_from_status() {
    let h = build();
    h.paper.faults(|f| f.drop_fill_events = true);
    let order = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    h.set_mark(BTC, "93000");
    h.pump();
    assert_eq!(
        h.oms.get_order(&tenant_a(), &order.order_id).unwrap().state,
        OrderState::Filled
    );
}

/// Applies missed fills, flags position drift and clears it once fixed.
#[test]
fn reconciler_applies_missed_fills_and_flags_mismatch() {
    let h = build();
    let order = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    h.set_mark(BTC, "93000");
    h.paper.tick();
    h.paper.drain_events(PAPER_A);
    assert_eq!(
        h.oms.get_order(&tenant_a(), &order.order_id).unwrap().state,
        OrderState::Acknowledged
    );
    let report = h.reconciler.run_once().unwrap();
    assert_eq!(report.fills_applied, 1);
    assert_eq!(
        h.oms.get_order(&tenant_a(), &order.order_id).unwrap().state,
        OrderState::Filled
    );
    let (qty, entry) = h.paper.position(PAPER_A, BTC).expect("simulated position");
    h.paper
        .set_position(PAPER_A, BTC, qty * Decimal::TWO, entry);
    let report = h.reconciler.run_once().unwrap();
    assert_eq!(report.mismatches, 1);
    let blocked = h
        .oms
        .submit_intent(&tenant_a(), &req(), "after-mismatch", None, None)
        .unwrap();
    assert_eq!(blocked.decision.primary_code(), ErrorCode::PositionUnknown);
    h.paper.set_position(PAPER_A, BTC, qty, entry);
    let report = h.reconciler.run_once().unwrap();
    assert_eq!(report.cleared, 1);
    let allowed = h
        .oms
        .submit_intent(&tenant_a(), &req(), "after-fix", None, None)
        .unwrap();
    assert!(allowed.decision.allowed());
}

/// Resolves a lost cancel response through reconciliation.
#[test]
fn cancel_timeout_is_resolved_by_reconciliation() {
    let h = build();
    let order = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    h.paper.faults(|f| f.cancel_timeout_next = 1);
    let pending = h.oms.cancel_order(&tenant_a(), &order.order_id).unwrap();
    assert_eq!(pending.state, OrderState::CancelPending);
    h.clock.advance(1_000);
    h.oms.dispatch_pending(50).unwrap();
    assert_eq!(
        h.oms.get_order(&tenant_a(), &order.order_id).unwrap().state,
        OrderState::Canceled
    );
    assert_eq!(
        h.with_uow(|uow| uow.reservations().active_total(PAPER_A, None)),
        Decimal::ZERO
    );
}

/// Blocks during an outage, then pauses trading after a reject spike.
#[test]
fn venue_outage_fails_cleanly_and_rejects_count() {
    let h = build();
    h.paper.faults(|f| f.unavailable = true);
    let blocked = h
        .oms
        .submit_intent(&tenant_a(), &req(), "down", None, None)
        .unwrap();
    assert_eq!(blocked.decision.primary_code(), ErrorCode::VenueUnavailable);
    h.paper.faults(|f| {
        f.unavailable = false;
        f.reject_next = 5;
    });
    for n in 0..5 {
        let result = h
            .oms
            .submit_intent(&tenant_a(), &req(), &format!("r{n}"), None, None)
            .unwrap();
        assert_eq!(result.orders[0].state, OrderState::Rejected);
    }
    let paused = h
        .oms
        .submit_intent(&tenant_a(), &req(), "after-rejects", None, None)
        .unwrap();
    assert_eq!(paused.decision.decision, Decision::Pause);
}

/// Fails an order the venue refused before sending and releases margin.
#[test]
fn adapter_unavailable_at_send_fails_the_order() {
    let settings = OmsSettings {
        inline_dispatch: false,
        ..OmsSettings::default()
    };
    let h = build_with(settings, d("100000"));
    let order = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    h.paper.faults(|f| f.unavailable = true);
    h.oms.dispatch_pending(50).unwrap();
    let last = h.oms.get_order(&tenant_a(), &order.order_id).unwrap();
    assert_eq!(last.state, OrderState::Failed);
    assert_eq!(
        h.with_uow(|uow| uow.reservations().active_total(PAPER_A, None)),
        Decimal::ZERO
    );
    assert_eq!(h.paper.submit_calls(), 1);
}

/// Refuses to cancel while the submit outcome is unknown.
#[test]
fn cancel_while_unknown_is_refused() {
    let h = build();
    h.paper.faults(|f| f.drop_ack_next = 1);
    let order = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    assert_eq!(order.state, OrderState::UnknownReconciling);
    let err = h
        .oms
        .cancel_order(&tenant_a(), &order.order_id)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::OrderUnknown);
    assert!(err.retryable);
}

/// Exhausts the resubmit budget when the venue keeps losing the order.
#[test]
fn resubmit_budget_is_bounded() {
    let h = build();
    h.paper.faults(|f| f.timeout_before_next = 10);
    let order = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    for _ in 0..10 {
        h.clock.advance(60_000);
        h.oms.dispatch_pending(50).unwrap();
    }
    let last = h.oms.get_order(&tenant_a(), &order.order_id).unwrap();
    assert_eq!(last.state, OrderState::Failed);
    assert_eq!(last.submit_attempts, 3);
    assert_eq!(h.paper.submit_calls(), 3);
}

/// The paper venue seen through a moving window: the next position
/// listing shows `skew` more of every position (a fill landing between
/// pulling the fills and listing the positions), and with `hide_fills` the
/// next fill listing is empty (a fill still in flight). Only as a
/// `simulator` does it offer the simulator's reconciliation view.
struct Blink {
    /// The simulator.
    inner: Arc<PaperVenue>,
    /// Quantity added to the next listing.
    skew: Mutex<Option<Decimal>>,
    /// Hide the fills from the next listing.
    hide_fills: Mutex<bool>,
    /// Offer the simulator's reconciliation view.
    simulator: bool,
}

impl TradingAdapter for Blink {
    /// Returns the simulator's name.
    fn name(&self) -> String {
        self.inner.name()
    }
    /// Returns the simulator's capabilities.
    fn capabilities(&self, account_id: &str) -> PortResult<TradingCapabilities> {
        self.inner.capabilities(account_id)
    }
    /// Returns the simulator's health.
    fn health(&self) -> PortResult<HealthState> {
        self.inner.health()
    }
    /// Returns the simulator's balances.
    fn account_snapshot(&self, account_id: &str) -> PortResult<VenueAccountSnapshot> {
        self.inner.account_snapshot(account_id)
    }
    /// Lists the simulator's open orders.
    fn list_open_orders(&self, account_id: &str) -> PortResult<Vec<VenueOrderState>> {
        self.inner.list_open_orders(account_id)
    }
    /// Lists the positions, skewed once.
    fn list_positions(&self, account_id: &str) -> PortResult<Vec<VenuePosition>> {
        let mut positions = self.inner.list_positions(account_id)?;
        if let Some(skew) = self.skew.lock().unwrap().take() {
            for position in &mut positions {
                position.signed_qty += skew;
            }
        }
        Ok(positions)
    }
    /// Lists the simulator's fills, none once when hidden.
    fn list_recent_fills(&self, account_id: &str, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        if std::mem::take(&mut *self.hide_fills.lock().unwrap()) {
            return Ok(Vec::new());
        }
        self.inner.list_recent_fills(account_id, since_ms)
    }
    /// Reads the simulator's view when acting as a simulator.
    fn reconcile_view(&self, account_id: &str) -> Option<SimulatorView> {
        if self.simulator {
            self.inner.reconcile_view(account_id)
        } else {
            None
        }
    }
    /// Submits to the simulator.
    fn submit_order(&self, request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        self.inner.submit_order(request)
    }
    /// Cancels on the simulator.
    fn cancel_order(&self, account_id: &str, client_order_id: &str) -> PortResult<VenueOrderState> {
        self.inner.cancel_order(account_id, client_order_id)
    }
    /// Amends on the simulator.
    fn amend_order(
        &self,
        account_id: &str,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        self.inner.amend_order(
            account_id,
            client_order_id,
            limit_price,
            trigger_price,
            quantity_base,
        )
    }
    /// Queries the simulator.
    fn get_order_by_client_id(
        &self,
        account_id: &str,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        self.inner
            .get_order_by_client_id(account_id, client_order_id)
    }
}

/// A simulator fill not yet recorded makes the comparison wait (Python
/// `test_reconciler_waits_for_fills_in_flight`): the simulator's positions
/// and fill ids are read in one step and compared only when the database
/// holds exactly those fills; a lasting drift is flagged.
#[test]
fn reconciler_waits_for_fills_in_flight() {
    let h = build();
    let order = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "k", None, None)
        .unwrap()
        .orders[0]
        .clone();
    h.set_mark(BTC, "93000");
    h.paper.tick();
    h.paper.drain_events(PAPER_A);
    let blink = Arc::new(Blink {
        inner: Arc::clone(&h.paper),
        skew: Mutex::new(None),
        hide_fills: Mutex::new(true),
        simulator: true,
    });
    let reconciler = Reconciler::new(
        Arc::clone(&h.store),
        Arc::new(ModeResolver::new(blink.clone()).with(OrderMode::Paper, blink.clone())),
        Arc::clone(&h.oms),
        h.clock.clone(),
        Arc::new(SequentialIds::new("late")),
        h.metrics.clone(),
    );
    let report = reconciler.run_once().unwrap();
    assert_eq!((report.mismatches, report.fills_applied), (0, 0));
    let report = reconciler.run_once().unwrap();
    assert_eq!((report.mismatches, report.fills_applied), (0, 1));
    assert_eq!(
        h.oms.get_order(&tenant_a(), &order.order_id).unwrap().state,
        OrderState::Filled
    );
    let (qty, entry) = h.paper.position(PAPER_A, BTC).expect("simulated position");
    h.paper
        .set_position(PAPER_A, BTC, qty * Decimal::TWO, entry);
    let report = reconciler.run_once().unwrap();
    assert_eq!(report.mismatches, 1);
}

/// A difference a second read does not confirm (the venue moved between
/// the fills and the positions) is not flagged; one that persists is.
#[test]
fn reconciler_flags_only_confirmed_differences() {
    let h = build();
    h.oms
        .submit_intent(&tenant_a(), &req(), "k", None, None)
        .unwrap();
    let blink = Arc::new(Blink {
        inner: Arc::clone(&h.paper),
        skew: Mutex::new(None),
        hide_fills: Mutex::new(false),
        simulator: false,
    });
    let reconciler = Reconciler::new(
        Arc::clone(&h.store),
        Arc::new(ModeResolver::new(blink.clone()).with(OrderMode::Paper, blink.clone())),
        Arc::clone(&h.oms),
        h.clock.clone(),
        Arc::new(SequentialIds::new("blink")),
        h.metrics.clone(),
    );
    *blink.skew.lock().unwrap() = Some(d("0.001"));
    let report = reconciler.run_once().unwrap();
    assert_eq!(report.mismatches, 0, "a transient difference");
    let (qty, entry) = h.paper.position(PAPER_A, BTC).expect("simulated position");
    h.paper
        .set_position(PAPER_A, BTC, qty * Decimal::TWO, entry);
    let report = reconciler.run_once().unwrap();
    assert_eq!(report.mismatches, 1, "a lasting difference");
}
