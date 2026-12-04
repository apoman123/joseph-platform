// SPDX-License-Identifier: AGPL-3.0-only
//! End-to-end OMS flows on the paper venue; port of Python
//! `tests/integration/test_oms_flows.py`.

mod harness;

use harness::{BTC, PAPER_A, build, build_with, d, limit, req, sized, tenant_a, tenant_b};
use joseph_execution_core::ErrorCode;
use joseph_execution_core::demo_market::MOCK_ETH;
use joseph_execution_core::enums::{
    Decision, IntentSource, KillSwitchScope, OrderRole, OrderSide, OrderState, OrderType,
    PositionEffect,
};
use joseph_execution_core::oms::service::OmsSettings;
use joseph_execution_core::ports::{Clock, OrderQuery, Store, VenuePosition};
use rust_decimal::Decimal;
use serde_json::Value;

/// Returns the `position_id` of the first open position of tenant A.
fn first_position_id(h: &harness::Harness) -> String {
    let positions = h
        .oms
        .list_positions(&tenant_a(), None)
        .expect("positions list");
    positions[0]["position_id"]
        .as_str()
        .expect("position id")
        .to_owned()
}

/// Fills a market order at once and releases its reservation.
#[test]
fn market_order_fills_and_releases_reservation() {
    let h = build();
    let result = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k1", None, None)
        .unwrap();
    assert!(result.decision.allowed() && !result.replayed);
    let order = &result.orders[0];
    assert_eq!(order.state, OrderState::Filled);
    assert!(order.exchange_order_id.is_some());
    let (reserved, fills, actions) = h.with_uow(|uow| {
        (
            uow.reservations().active_total(PAPER_A, None),
            uow.fills().list("tenant-a", None, None, 500),
            uow.audit()
                .chain("tenant-a")
                .into_iter()
                .map(|e| e.action)
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(reserved, Decimal::ZERO);
    assert_eq!(fills.len(), 1);
    assert!(actions.contains(&"intent.created".to_owned()));
    assert!(actions.contains(&"order.submitted".to_owned()));
    let positions = h.oms.list_positions(&tenant_a(), None).unwrap();
    assert_eq!(positions[0]["quantity_base"], Value::from("0.01"));
}

/// Rests a limit order, then fills it as maker at the limit price.
#[test]
fn limit_order_rests_then_fills_as_maker() {
    let h = build();
    let order = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "k1", None, None)
        .unwrap()
        .orders[0]
        .clone();
    assert_eq!(order.state, OrderState::Acknowledged);
    let reserved = h.with_uow(|uow| uow.reservations().active_for_order(&order.order_id));
    assert!(reserved.is_some_and(|r| r > Decimal::ZERO));
    h.set_mark(BTC, "93900");
    h.pump();
    let filled = h.oms.get_order(&tenant_a(), &order.order_id).unwrap();
    assert_eq!(filled.state, OrderState::Filled);
    assert_eq!(filled.avg_fill_price, Some(d("94000")));
    assert_eq!(
        h.with_uow(|uow| uow.reservations().active_for_order(&order.order_id)),
        None
    );
}

/// Keeps the reservation through partial fills until the order is done.
#[test]
fn partial_fills_keep_reservation_until_terminal() {
    let h = build();
    h.paper.faults(|f| f.partial_fill_fraction = Some(d("0.5")));
    let order = h
        .oms
        .submit_intent(
            &tenant_a(),
            &sized(limit("94000"), "0.040"),
            "k1",
            None,
            None,
        )
        .unwrap()
        .orders[0]
        .clone();
    h.set_mark(BTC, "93000");
    h.pump();
    let partial = h.oms.get_order(&tenant_a(), &order.order_id).unwrap();
    assert_eq!(partial.state, OrderState::PartiallyFilled);
    assert!(
        h.with_uow(|uow| uow.reservations().active_for_order(&order.order_id))
            .is_some()
    );
    for _ in 0..30 {
        h.pump();
    }
    let done = h.oms.get_order(&tenant_a(), &order.order_id).unwrap();
    assert_eq!(done.state, OrderState::Filled);
    assert_eq!(done.filled_base, d("0.04"));
    let (reserved, filled) = h.with_uow(|uow| {
        (
            uow.reservations().active_for_order(&order.order_id),
            uow.fills()
                .list("tenant-a", None, None, 500)
                .iter()
                .map(|f| f.quantity_base)
                .sum::<Decimal>(),
        )
    });
    assert_eq!(reserved, None);
    assert_eq!(filled, d("0.04"));
}

/// Spawns reduce-only SL/TP children and cancels the sibling on a fill.
#[test]
fn bracket_children_and_oco() {
    let h = build();
    let mut request = req();
    request.bracket.stop_loss = Some(joseph_execution_core::domain::intents::StopLossSpec {
        trigger: d("94000"),
        basis: joseph_execution_core::enums::PriceBasis::Mark,
    });
    request.bracket.take_profit = vec![joseph_execution_core::domain::intents::TakeProfitSpec {
        trigger: d("96000"),
        fraction: d("1"),
    }];
    let result = h
        .oms
        .submit_intent(&tenant_a(), &request, "k1", None, None)
        .unwrap();
    let children: Vec<_> = h
        .oms
        .list_orders(&tenant_a(), None, &[])
        .unwrap()
        .into_iter()
        .filter(|o| o.parent_order_id.is_some())
        .collect();
    let mut roles: Vec<OrderRole> = children.iter().map(|c| c.role).collect();
    roles.sort();
    assert_eq!(roles, vec![OrderRole::StopLoss, OrderRole::TakeProfit]);
    assert!(
        children
            .iter()
            .all(|c| c.reduce_only && c.side == OrderSide::Sell)
    );
    assert!(children.iter().all(|c| c.state == OrderState::Acknowledged));
    h.set_mark(BTC, "93950");
    h.pump();
    let states: Vec<(OrderRole, OrderState)> = h
        .oms
        .list_orders(&tenant_a(), None, &[])
        .unwrap()
        .into_iter()
        .filter(|o| o.parent_order_id.is_some())
        .map(|o| (o.role, o.state))
        .collect();
    assert!(states.contains(&(OrderRole::StopLoss, OrderState::Filled)));
    assert!(states.contains(&(OrderRole::TakeProfit, OrderState::Canceled)));
    assert!(h.oms.list_positions(&tenant_a(), None).unwrap().is_empty());
    assert_eq!(result.orders[0].role, OrderRole::Primary);
}

/// Sizes reduce-only closes so they never flip, and rejects oversized
/// reduce-only orders.
#[test]
fn close_never_flips_and_oversized_reduce_is_rejected() {
    let h = build();
    h.oms
        .submit_intent(&tenant_a(), &sized(req(), "0.020"), "open", None, None)
        .unwrap();
    let pos_id = first_position_id(&h);
    let half = h
        .oms
        .close_request(
            &tenant_a(),
            &pos_id,
            d("0.5"),
            OrderType::Market,
            None,
            IntentSource::ManualTicket,
        )
        .unwrap();
    assert_eq!(half.quantity_base, d("0.01"));
    assert!(half.reduce_only);
    assert_eq!(half.position_effect, PositionEffect::Reduce);
    let mut too_big = sized(req(), "0.030");
    too_big.side = OrderSide::Sell;
    too_big.position_effect = PositionEffect::Close;
    too_big.reduce_only = true;
    let rejected = h
        .oms
        .submit_intent(&tenant_a(), &too_big, "big", None, None)
        .unwrap();
    assert_eq!(rejected.decision.decision, Decision::Reject);
    assert!(rejected.orders.is_empty());
    let full = h
        .oms
        .close_request(
            &tenant_a(),
            &pos_id,
            Decimal::ONE,
            OrderType::Market,
            None,
            IntentSource::ManualTicket,
        )
        .unwrap();
    h.oms
        .submit_intent(&tenant_a(), &full, "close", None, None)
        .unwrap();
    assert!(h.oms.list_positions(&tenant_a(), None).unwrap().is_empty());
    let err = h
        .oms
        .close_request(
            &tenant_a(),
            &pos_id,
            Decimal::ONE,
            OrderType::Market,
            None,
            IntentSource::ManualTicket,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
}

/// Completes a full close across partial fills.
#[test]
fn full_close_completes_across_partial_fills() {
    let h = build();
    h.paper.faults(|f| f.partial_fill_fraction = Some(d("0.5")));
    h.oms
        .submit_intent(&tenant_a(), &sized(req(), "0.020"), "open", None, None)
        .unwrap();
    for _ in 0..30 {
        h.pump();
    }
    let positions = h.oms.list_positions(&tenant_a(), None).unwrap();
    assert_eq!(positions[0]["quantity_base"], Value::from("0.02"));
    let close = h
        .oms
        .close_request(
            &tenant_a(),
            &first_position_id(&h),
            Decimal::ONE,
            OrderType::Market,
            None,
            IntentSource::ManualTicket,
        )
        .unwrap();
    let result = h
        .oms
        .submit_intent(&tenant_a(), &close, "close", None, None)
        .unwrap();
    for _ in 0..30 {
        h.pump();
    }
    assert!(h.oms.list_positions(&tenant_a(), None).unwrap().is_empty());
    let last = h
        .oms
        .get_order(&tenant_a(), &result.orders[0].order_id)
        .unwrap();
    assert_eq!(last.state, OrderState::Filled);
    assert_eq!(last.filled_base, d("0.02"));
}

/// Reverses a position as a close followed by an opposite open.
#[test]
fn reverse_is_close_then_open() {
    let h = build();
    h.oms
        .submit_intent(&tenant_a(), &req(), "open", None, None)
        .unwrap();
    let close = h
        .oms
        .close_request(
            &tenant_a(),
            &first_position_id(&h),
            Decimal::ONE,
            OrderType::Market,
            None,
            IntentSource::ManualTicket,
        )
        .unwrap();
    h.oms
        .submit_intent(&tenant_a(), &close, "close", None, None)
        .unwrap();
    assert!(h.oms.list_positions(&tenant_a(), None).unwrap().is_empty());
    let mut short = req();
    short.side = OrderSide::Sell;
    h.oms
        .submit_intent(&tenant_a(), &short, "short", None, None)
        .unwrap();
    let positions = h.oms.list_positions(&tenant_a(), None).unwrap();
    assert_eq!(positions[0]["side"], Value::from("short"));
}

/// Cancels a resting order and lets the venue decide a cancel/fill race.
#[test]
fn cancel_resting_and_cancel_fill_race() {
    let h = build();
    let first = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "a", None, None)
        .unwrap()
        .orders[0]
        .clone();
    let canceled = h.oms.cancel_order(&tenant_a(), &first.order_id).unwrap();
    assert_eq!(canceled.state, OrderState::Canceled);
    assert_eq!(
        h.with_uow(|uow| uow.reservations().active_total(PAPER_A, None)),
        Decimal::ZERO
    );
    let second = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "b", None, None)
        .unwrap()
        .orders[0]
        .clone();
    h.paper.faults(|f| f.fill_before_cancel_next = 1);
    let raced = h.oms.cancel_order(&tenant_a(), &second.order_id).unwrap();
    assert_eq!(raced.state, OrderState::Filled);
    assert_eq!(raced.filled_base, d("0.01"));
    let again = h.oms.cancel_order(&tenant_a(), &second.order_id).unwrap();
    assert_eq!(again.state, OrderState::Filled);
}

/// Guards amendments by version, tick grid and the price band.
#[test]
fn amend_version_tick_and_success() {
    let h = build();
    let order = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "a", None, None)
        .unwrap()
        .orders[0]
        .clone();
    let stale = h
        .oms
        .amend_order(
            &tenant_a(),
            &order.order_id,
            Some(d("93900")),
            None,
            None,
            Some(order.version - 1),
        )
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::Conflict);
    let tick = h
        .oms
        .amend_order(
            &tenant_a(),
            &order.order_id,
            Some(d("93900.05")),
            None,
            None,
            Some(order.version),
        )
        .unwrap_err();
    assert_eq!(tick.code, ErrorCode::InvalidTickSize);
    let amended = h
        .oms
        .amend_order(
            &tenant_a(),
            &order.order_id,
            Some(d("93900")),
            None,
            Some(d("0.02")),
            Some(order.version),
        )
        .unwrap();
    assert_eq!(amended.limit_price, Some(d("93900")));
    assert_eq!(amended.quantity_base, d("0.02"));
    let band = h
        .oms
        .amend_order(
            &tenant_a(),
            &order.order_id,
            Some(d("10000")),
            None,
            None,
            None,
        )
        .unwrap_err();
    assert_eq!(band.code, ErrorCode::RiskLimit);
}

/// Blocks opening orders under a kill switch, lets reductions through, and
/// runs the cancel and flatten options on request.
#[test]
fn kill_switch_blocks_opening_allows_reduce_and_options() {
    let h = build();
    let a = tenant_a();
    h.oms.submit_intent(&a, &req(), "open", None, None).unwrap();
    let resting = h
        .oms
        .submit_intent(&a, &limit("90000"), "rest", None, None)
        .unwrap();
    h.kill_switches
        .set(
            &a,
            KillSwitchScope::Account,
            Some(PAPER_A),
            true,
            false,
            false,
            "test",
        )
        .unwrap();
    assert_eq!(
        h.oms
            .get_order(&a, &resting.orders[0].order_id)
            .unwrap()
            .state,
        OrderState::Acknowledged
    );
    let blocked = h
        .oms
        .submit_intent(&a, &req(), "blocked", None, None)
        .unwrap();
    assert_eq!(blocked.decision.decision, Decision::Block);
    assert_eq!(
        blocked.decision.primary_code(),
        ErrorCode::KillSwitchEngaged
    );
    let close = h
        .oms
        .close_request(
            &a,
            &first_position_id(&h),
            Decimal::ONE,
            OrderType::Market,
            None,
            IntentSource::ManualTicket,
        )
        .unwrap();
    assert!(
        h.oms
            .submit_intent(&a, &close, "close", None, None)
            .unwrap()
            .decision
            .allowed()
    );
    h.kill_switches
        .set(
            &a,
            KillSwitchScope::Global,
            None,
            false,
            false,
            false,
            "release",
        )
        .unwrap();
    h.kill_switches
        .set(
            &a,
            KillSwitchScope::Account,
            Some(PAPER_A),
            false,
            false,
            false,
            "release",
        )
        .unwrap();
    h.oms
        .submit_intent(&a, &req(), "again", None, None)
        .unwrap();
    h.kill_switches
        .set(&a, KillSwitchScope::Global, None, true, true, true, "panic")
        .unwrap();
    assert_eq!(
        h.oms
            .get_order(&a, &resting.orders[0].order_id)
            .unwrap()
            .state,
        OrderState::Canceled
    );
    assert!(h.oms.list_positions(&a, None).unwrap().is_empty());
    let engaged = h.with_uow(|uow| {
        uow.audit()
            .chain("tenant-a")
            .iter()
            .filter(|e| e.action == "kill_switch.engaged")
            .count()
    });
    assert_eq!(engaged, 2);
}

/// Blocks new exposure on a stale quote or a stale book.
#[test]
fn stale_market_data_blocks_new_exposure() {
    let h = build();
    h.market
        .set_mark(BTC, d("95000"), 1, Some(h.clock.now_ms()));
    h.clock.advance(60_000);
    let result = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k", None, None)
        .unwrap();
    assert_eq!(result.decision.decision, Decision::Block);
    assert_eq!(result.decision.primary_code(), ErrorCode::MarketStale);
    h.market.set_book_stale(MOCK_ETH, true);
    h.market.set_mark(MOCK_ETH, d("3400"), 1, None);
    let mut eth = sized(req(), "0.10");
    eth.instrument_id = MOCK_ETH.to_owned();
    let result = h
        .oms
        .submit_intent(&tenant_a(), &eth, "eth", None, None)
        .unwrap();
    assert_eq!(result.decision.decision, Decision::Block);
}

/// Pauses new exposure once the daily loss limit is reached.
#[test]
fn daily_loss_pauses_new_exposure() {
    let h = build();
    h.store
        .transact(|uow| {
            let values = [("max_daily_loss".to_owned(), "10".to_owned())]
                .into_iter()
                .collect();
            uow.risk_limits().put("tenant-a", PAPER_A, values);
            Ok(())
        })
        .unwrap();
    h.oms
        .submit_intent(&tenant_a(), &sized(req(), "0.100"), "open", None, None)
        .unwrap();
    h.set_mark(BTC, "94000");
    let close = h
        .oms
        .close_request(
            &tenant_a(),
            &first_position_id(&h),
            Decimal::ONE,
            OrderType::Market,
            None,
            IntentSource::ManualTicket,
        )
        .unwrap();
    h.oms
        .submit_intent(&tenant_a(), &close, "close", None, None)
        .unwrap();
    let paused = h
        .oms
        .submit_intent(&tenant_a(), &req(), "next", None, None)
        .unwrap();
    assert_eq!(paused.decision.decision, Decision::Pause);
}

/// Refuses orders beyond free margin and isolates tenants.
#[test]
fn insufficient_margin_and_tenant_isolation() {
    let h = build_with(OmsSettings::default(), d("1000"));
    h.ensure_paper_account("tenant-c");
    let mut big = sized(req(), "1.000");
    big.leverage = Decimal::ONE;
    let result = h
        .oms
        .submit_intent(&tenant_a(), &big, "big", None, None)
        .unwrap();
    assert_eq!(
        result.decision.primary_code(),
        ErrorCode::InsufficientMargin
    );
    let order = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "x", None, None)
        .unwrap()
        .orders[0]
        .clone();
    let err = h.oms.get_order(&tenant_b(), &order.order_id).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(h.oms.cancel_order(&tenant_b(), &order.order_id).is_err());
    assert!(
        h.oms
            .list_orders(&tenant_b(), None, &[])
            .unwrap()
            .is_empty()
    );
    assert!(
        h.oms
            .submit_intent(&tenant_b(), &req(), "steal", None, None)
            .is_err()
    );
}

/// Skips unmanaged venue holdings but flags managed unexpected ones.
#[test]
fn reconciler_skips_unmanaged_holdings() {
    let h = build();
    assert!(
        h.oms
            .submit_intent(&tenant_a(), &req(), "k1", None, None)
            .unwrap()
            .decision
            .allowed()
    );
    let emerging = VenuePosition {
        instrument_id: "oes:stock:7777".to_owned(),
        signed_qty: d("3000"),
        entry_price: Some(d("35")),
        unmanaged_note: Some("7777 is an emerging-board holding".to_owned()),
    };
    h.paper.set_extra_positions(PAPER_A, vec![emerging.clone()]);
    let report = h.reconciler.run_once().unwrap();
    assert_eq!((report.mismatches, report.unmanaged), (0, 1));
    assert!(
        h.oms
            .submit_intent(&tenant_a(), &req(), "k2", None, None)
            .unwrap()
            .decision
            .allowed()
    );
    h.paper.set_extra_positions(
        PAPER_A,
        vec![VenuePosition {
            instrument_id: "twse:stock:7777".to_owned(),
            unmanaged_note: None,
            ..emerging
        }],
    );
    let report = h.reconciler.run_once().unwrap();
    assert_eq!((report.mismatches, report.unmanaged), (1, 0));
    let blocked = h
        .oms
        .submit_intent(&tenant_a(), &req(), "k3", None, None)
        .unwrap();
    assert_eq!(blocked.decision.primary_code(), ErrorCode::PositionUnknown);
}

/// Replays a reused idempotency key and refuses it with another body.
#[test]
fn idempotency_key_replays_and_conflicts() {
    let h = build();
    let first = h
        .oms
        .submit_intent(&tenant_a(), &req(), "same", None, None)
        .unwrap();
    let again = h
        .oms
        .submit_intent(&tenant_a(), &req(), "  same  ", None, None)
        .unwrap();
    assert!(again.replayed);
    assert_eq!(again.intent, first.intent);
    assert_eq!(h.paper.submit_calls(), 1);
    let err = h
        .oms
        .submit_intent(&tenant_a(), &sized(req(), "0.020"), "same", None, None)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::IdempotencyConflict);
    let empty = h
        .oms
        .submit_intent(&tenant_a(), &req(), "   ", None, None)
        .unwrap_err();
    assert_eq!(empty.code, ErrorCode::ValidationFailed);
    let looked = h
        .oms
        .lookup(&tenant_a(), "same")
        .unwrap()
        .expect("key is used");
    assert!(looked.replayed);
    let orders = h.with_uow(|uow| {
        uow.orders().list(&OrderQuery {
            tenant_id: Some("tenant-a".to_owned()),
            ..OrderQuery::default()
        })
    });
    assert_eq!(orders.len(), 1);
}

/// Requires a preview token for manual LIVE orders and binds it to the
/// previewed parameters.
#[test]
fn live_manual_orders_need_a_matching_preview() {
    let h = build();
    let mut live = req();
    live.mode = joseph_execution_core::enums::OrderMode::Live;
    let err = h
        .oms
        .submit_intent(&tenant_a(), &live, "live", None, None)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::PreviewRequired);
    let preview = h.oms.preview(&tenant_a(), &req(), None).unwrap();
    assert!(preview.allowed);
    let mut confirmed = preview.normalized.clone();
    confirmed.preview_token = Some(preview.token.clone());
    assert!(
        h.oms
            .submit_intent(&tenant_a(), &confirmed, "ok", None, None)
            .unwrap()
            .decision
            .allowed()
    );
    let mut tampered = sized(preview.normalized.clone(), "0.020");
    tampered.preview_token = Some(preview.token.clone());
    let err = h
        .oms
        .submit_intent(&tenant_a(), &tampered, "bad", None, None)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::PreviewRequired);
    h.clock.advance(31_000);
    let mut late = preview.normalized.clone();
    late.preview_token = Some(preview.token);
    let err = h
        .oms
        .submit_intent(&tenant_a(), &late, "late", None, None)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::PreviewExpired);
}

/// Keeps every tenant's audit chain verifiable after a busy session.
#[test]
fn audit_chain_verifies_after_flows() {
    let h = build();
    h.oms
        .submit_intent(&tenant_a(), &req(), "a", None, None)
        .unwrap();
    let resting = h
        .oms
        .submit_intent(&tenant_a(), &limit("94000"), "b", None, None)
        .unwrap();
    h.oms
        .cancel_order(&tenant_a(), &resting.orders[0].order_id)
        .unwrap();
    h.oms
        .submit_intent(&tenant_b(), &req(), "c", None, None)
        .unwrap_err();
    let mut b = req();
    b.account_id = "acct-paper-tenant-b".to_owned();
    h.oms
        .submit_intent(&tenant_b(), &b, "c", None, None)
        .unwrap();
    let (a_ok, b_ok, a_len) = h.with_uow(|uow| {
        (
            joseph_execution_core::oms::audit_log::AuditLog::verify(uow, "tenant-a"),
            joseph_execution_core::oms::audit_log::AuditLog::verify(uow, "tenant-b"),
            uow.audit().chain("tenant-a").len(),
        )
    });
    assert!(a_ok && b_ok);
    assert!(a_len >= 6);
}
