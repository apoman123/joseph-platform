// SPDX-License-Identifier: AGPL-3.0-only
//! Order state machine, positions, intents and domain value objects.
//!
//! Ports of the Python `tests/unit/test_orders.py` and
//! `tests/unit/test_positions_intents.py`.

mod common;

use std::collections::BTreeSet;

use common::{BTC, d, schema};
use joseph_execution_core::decimals;
use joseph_execution_core::domain::audit::{self, AuditEvent, ChainFields, GENESIS_HASH};
use joseph_execution_core::domain::deployments::{
    Deployment, DeploymentLimits, LiveConsent, SizingModel, consent_scope_hash,
};
use joseph_execution_core::domain::intents::{
    Bracket, OrderIntentRequest, StopLossSpec, TakeProfitSpec,
};
use joseph_execution_core::domain::kill_switch::KillSwitch;
use joseph_execution_core::domain::orders::{self, Fill, NewOrder, Order, TRANSITIONS};
use joseph_execution_core::domain::positions::Position;
use joseph_execution_core::domain::risk::{RiskCheckResult, RiskDecision};
use joseph_execution_core::enums::{
    CheckOutcome, Decision, DeploymentMode, DeploymentState, IntentSource, KillSwitchScope,
    OrderMode, OrderRole, OrderSide, OrderState, OrderType, PositionEffect, PriceBasis, RiskDomain,
    TimeInForce,
};
use joseph_execution_core::error::{ErrorCode, ErrorKind};
use joseph_execution_core::ids;
use rust_decimal::Decimal;
use serde_json::json;

/// Builds paper limit buy `o1` (client id `c1`) of `qty` mock BTC at 100
/// in `state`, version 0.
fn order(state: OrderState, qty: &str) -> Order {
    let mut order = Order::draft(
        NewOrder {
            order_id: "o1".into(),
            intent_id: "i1".into(),
            tenant_id: "t".into(),
            account_id: "a".into(),
            instrument_id: BTC.into(),
            client_order_id: "c1".into(),
            mode: OrderMode::Paper,
            role: OrderRole::Primary,
            side: OrderSide::Buy,
            order_type: OrderType::Limit,
            time_in_force: TimeInForce::Gtc,
            quantity_base: d(qty),
            reduce_only: false,
            limit_price: Some(d("100")),
            trigger_price: None,
            trigger_basis: None,
            parent_order_id: None,
            strategy_version_id: None,
            signal_id: None,
        },
        1,
    );
    order.state = state;
    order
}

/// Builds a fee-free maker buy fill `f-<fid>` of order `o1` with venue
/// fill id `fid`, `qty` and `price`.
fn fill(fid: &str, qty: &str, price: &str) -> Fill {
    Fill {
        fill_id: format!("f-{fid}"),
        order_id: "o1".into(),
        account_id: "a".into(),
        instrument_id: BTC.into(),
        exchange_fill_id: fid.into(),
        side: OrderSide::Buy,
        price: d(price),
        quantity_base: d(qty),
        fee: Decimal::ZERO,
        fee_asset: "USD".into(),
        liquidity: "maker".into(),
        ts_ms: 2,
        mode: OrderMode::Paper,
        realized_pnl: Decimal::ZERO,
    }
}

/// Applies table transitions and refuses every other pair, keeping the
/// state (`test_transition_table_is_exhaustive`).
#[test]
fn transition_table_is_exhaustive() {
    for &current in OrderState::ALL {
        for &target in OrderState::ALL {
            let mut order = order(current, "1");
            let allowed = orders::targets(current).contains(&target);
            let outcome = order.transition(target, 5, None);
            if allowed {
                assert!(outcome.is_ok(), "{current} -> {target}");
                assert_eq!(order.state, target);
            } else {
                let error = outcome.expect_err("an illegal transition fails");
                assert!(
                    matches!(error.kind, ErrorKind::InvalidTransition { .. }),
                    "{current} -> {target}"
                );
                assert_eq!(error.code, ErrorCode::Conflict);
                assert_eq!(order.state, current);
            }
        }
    }
}

/// Gives terminal states no outgoing transitions.
#[test]
fn terminal_states_are_absorbing() {
    let terminal: Vec<OrderState> = OrderState::ALL
        .iter()
        .copied()
        .filter(|s| s.is_terminal())
        .collect();
    assert_eq!(
        terminal,
        [
            OrderState::Filled,
            OrderState::Rejected,
            OrderState::Canceled,
            OrderState::Expired,
            OrderState::Failed,
        ]
    );
    for state in terminal {
        assert!(orders::targets(state).is_empty(), "{state}");
    }
}

/// Covers every state with exactly one row of the transition table.
#[test]
fn every_state_has_a_row() {
    let rows: Vec<OrderState> = TRANSITIONS.iter().map(|(s, _)| *s).collect();
    let unique: BTreeSet<OrderState> = rows.iter().copied().collect();
    assert_eq!(rows.len(), unique.len());
    assert_eq!(unique, OrderState::ALL.iter().copied().collect());
}

/// Increments the order version by one per transition.
#[test]
fn version_increments_on_each_mutation() {
    let mut order = order(OrderState::Acknowledged, "1");
    order
        .transition(OrderState::PartiallyFilled, 2, None)
        .unwrap();
    order
        .transition(OrderState::CancelPending, 3, None)
        .unwrap();
    assert_eq!(order.version, 2);
}

/// Changes nothing when the same venue fill is applied twice.
#[test]
fn fill_is_idempotent_by_venue_fill_id() {
    let mut order = order(OrderState::Acknowledged, "2");
    assert!(order.apply_fill(&fill("x", "1", "100"), 3).unwrap());
    assert!(!order.apply_fill(&fill("x", "1", "100"), 4).unwrap());
    assert_eq!(order.filled_base, d("1"));
    assert_eq!(order.state, OrderState::PartiallyFilled);
}

/// Accumulates fills to FILLED with a volume-weighted price.
#[test]
fn fills_complete_order_with_weighted_average() {
    let mut order = order(OrderState::Acknowledged, "2");
    order.apply_fill(&fill("a", "1", "100"), 3).unwrap();
    order.apply_fill(&fill("b", "1", "110"), 4).unwrap();
    assert_eq!(order.state, OrderState::Filled);
    assert_eq!(order.avg_fill_price, Some(d("105")));
}

/// Rejects an overfill with CONFLICT, leaving the filled quantity at zero.
#[test]
fn overfill_is_rejected() {
    let mut order = order(OrderState::Acknowledged, "1");
    let error = order
        .apply_fill(&fill("a", "1.5", "100"), 3)
        .expect_err("an overfill fails");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(order.filled_base, Decimal::ZERO);
}

/// Keeps CANCEL_PENDING on a partial fill; the completing fill sets FILLED.
#[test]
fn fill_during_cancel_pending_stays_pending() {
    let mut order = order(OrderState::CancelPending, "2");
    order.apply_fill(&fill("a", "1", "100"), 3).unwrap();
    assert_eq!(order.state, OrderState::CancelPending);
    order.apply_fill(&fill("b", "1", "100"), 4).unwrap();
    assert_eq!(order.state, OrderState::Filled);
}

/// Records venue truth on a terminal order without leaving its state.
#[test]
fn late_fill_on_terminal_order_keeps_state() {
    let mut order = order(OrderState::Canceled, "2");
    assert!(order.apply_fill(&fill("a", "1", "100"), 3).unwrap());
    assert_eq!(order.state, OrderState::Canceled);
    assert_eq!(order.filled_base, d("1"));
    assert!(order.state_reason.as_deref().is_some_and(|r| !r.is_empty()));
}

/// Amends only working orders and never below the filled quantity.
#[test]
fn amend_requires_working_order_and_quantity_above_filled() {
    let mut order = order(OrderState::Acknowledged, "2");
    order.apply_fill(&fill("a", "1", "100"), 3).unwrap();
    assert!(order.amend(4, None, None, Some(d("1"))).is_err());
    order.amend(4, Some(d("99")), None, Some(d("3"))).unwrap();
    assert_eq!(order.limit_price, Some(d("99")));
    assert_eq!(order.quantity_base, d("3"));
    assert!(
        self::order(OrderState::Filled, "1")
            .amend(5, Some(d("1")), None, None)
            .is_err()
    );
}

/// Moves SUBMITTING to ACKNOWLEDGED with the venue order id.
#[test]
fn acknowledge_sets_exchange_id() {
    let mut order = order(OrderState::Submitting, "1");
    order.acknowledge(Some("x-1"), 3).unwrap();
    assert_eq!(order.state, OrderState::Acknowledged);
    assert_eq!(order.exchange_order_id.as_deref(), Some("x-1"));
}

/// Serializes orders and fills to valid contract objects.
#[test]
fn contract_shape() {
    let mut order = order(OrderState::Acknowledged, "1");
    order.apply_fill(&fill("a", "0.5", "100"), 3).unwrap();
    schema::validate("execution.schema.json", "Order", &order.to_contract());
    schema::validate(
        "execution.schema.json",
        "Fill",
        &fill("a", "0.5", "100").to_contract(),
    );
}

/// Builds a flat paper position on the mock BTC perpetual.
fn position() -> Position {
    Position::flat("t", "a", BTC, OrderMode::Paper)
}

/// Averages the entry price over increasing fills.
#[test]
fn position_open_increase_and_average() {
    let mut pos = position();
    pos.apply_fill(OrderSide::Buy, d("1"), d("100"), d("0"), 1, None);
    pos.apply_fill(OrderSide::Buy, d("1"), d("110"), d("0"), 2, None);
    assert_eq!(pos.signed_qty, d("2"));
    assert_eq!(pos.entry_price, Some(d("105")));
    assert_eq!(pos.side(), "long");
}

/// Realizes PnL against the average entry, net of fees, on a reduction.
#[test]
fn position_reduce_realizes_pnl_net_of_fee() {
    let mut pos = position();
    pos.apply_fill(OrderSide::Buy, d("2"), d("100"), d("1"), 1, None);
    let realized = pos.apply_fill(OrderSide::Sell, d("1"), d("110"), d("0.5"), 2, None);
    assert_eq!(realized, d("9.5"));
    assert_eq!(pos.signed_qty, d("1"));
    assert_eq!(pos.entry_price, Some(d("100")));
    assert_eq!(pos.realized_pnl, d("8.5"));
}

/// Opens the remainder at the fill price when a fill crosses zero.
#[test]
fn position_flip_resets_entry() {
    let mut pos = position();
    pos.apply_fill(OrderSide::Buy, d("1"), d("100"), d("0"), 1, None);
    pos.apply_fill(OrderSide::Sell, d("3"), d("90"), d("0"), 2, None);
    assert_eq!(pos.signed_qty, d("-2"));
    assert_eq!(pos.entry_price, Some(d("90")));
    assert_eq!(pos.realized_pnl, d("-10"));
    assert_eq!(pos.side(), "short");
}

/// Clears the entry when a position closes fully.
#[test]
fn position_close_to_flat() {
    let mut pos = position();
    pos.apply_fill(OrderSide::Sell, d("1"), d("100"), d("0"), 1, None);
    pos.apply_fill(OrderSide::Buy, d("1"), d("80"), d("0"), 2, None);
    assert_eq!(pos.side(), "flat");
    assert_eq!(pos.entry_price, None);
    assert_eq!(pos.realized_pnl, d("20"));
}

/// Derives unrealized PnL from the mark and margin from the leverage.
#[test]
fn unrealized_and_margin() {
    let mut pos = position();
    pos.apply_fill(OrderSide::Buy, d("2"), d("100"), d("0"), 1, Some(d("4")));
    assert_eq!(pos.unrealized_pnl(Some(d("110"))), Some(d("20")));
    assert_eq!(pos.unrealized_pnl(None), None);
    assert_eq!(pos.margin(), d("50"));
}

/// Builds a kill switch of tenant `t` in `scope` on `target` that neither
/// cancels nor flattens, engaged when `engaged`.
fn switch(scope: KillSwitchScope, target: Option<&str>, engaged: bool) -> KillSwitch {
    KillSwitch {
        tenant_id: "t".into(),
        scope,
        target_id: target.map(str::to_owned),
        engaged,
        cancel_open_orders: false,
        flatten_positions: false,
        reason: "r".into(),
        actor: "u".into(),
        changed_at_ms: 1,
    }
}

/// Builds the default paper intent request: a manual GTC limit buy of 1
/// mock BTC at 100 on account `a`.
fn request() -> OrderIntentRequest {
    let mut req = OrderIntentRequest::draft(
        "a",
        BTC,
        OrderSide::Buy,
        OrderType::Limit,
        d("1"),
        OrderMode::Paper,
        IntentSource::ManualTicket,
    );
    req.limit_price = Some(d("100"));
    req
}

/// Rejects inconsistent requests with VALIDATION_FAILED
/// (`test_request_validation`, one row per parametrized case).
#[test]
fn request_validation() {
    /// Edits the default request of one case.
    type Edit = fn(&mut OrderIntentRequest);
    let cases: [(&str, Edit); 8] = [
        ("zero quantity", |r| r.quantity_base = Decimal::ZERO),
        ("limit without price", |r| r.limit_price = None),
        ("market with price", |r| r.order_type = OrderType::Market),
        ("stop without trigger", |r| {
            r.order_type = OrderType::StopMarket;
            r.limit_price = None;
        }),
        ("close not reduce-only", |r| {
            r.position_effect = PositionEffect::Close;
        }),
        ("strategy without ids", |r| {
            r.source = IntentSource::Strategy
        }),
        ("zero leverage", |r| r.leverage = Decimal::ZERO),
        ("take-profit over 1", |r| {
            r.bracket = Bracket {
                stop_loss: None,
                take_profit: vec![
                    TakeProfitSpec {
                        trigger: d("110"),
                        fraction: d("0.6"),
                    },
                    TakeProfitSpec {
                        trigger: d("120"),
                        fraction: d("0.6"),
                    },
                ],
            };
        }),
    ];
    assert!(request().validate().is_ok());
    for (name, edit) in cases {
        let mut req = request();
        edit(&mut req);
        let error = req.validate().expect_err(name);
        assert_eq!(error.code, ErrorCode::ValidationFailed, "{name}");
    }
}

/// Round-trips the contract losslessly; the body hash ignores preview
/// tokens.
#[test]
fn request_round_trip_and_body_hash() {
    let mut req = request();
    req.bracket = Bracket {
        stop_loss: Some(StopLossSpec {
            trigger: d("95"),
            basis: PriceBasis::Mark,
        }),
        take_profit: vec![TakeProfitSpec {
            trigger: d("110"),
            fraction: Decimal::ONE,
        }],
    };
    let body = req.to_contract();
    schema::validate("execution.schema.json", "OrderIntentRequest", &body);
    let again = OrderIntentRequest::from_contract(&body).unwrap();
    assert_eq!(again, req);
    let mut tokened_body = body.clone();
    tokened_body["preview_token"] = json!("abc");
    let tokened = OrderIntentRequest::from_contract(&tokened_body).unwrap();
    assert_eq!(tokened.preview_token.as_deref(), Some("abc"));
    assert_eq!(tokened.body_hash(), req.body_hash());
    let mut bigger = request();
    bigger.quantity_base = d("2");
    assert_ne!(bigger.body_hash(), req.body_hash());
}

/// Breaks chain verification when a record is changed, removed or
/// reordered.
#[test]
fn audit_chain_detects_tampering() {
    let mut chain: Vec<AuditEvent> = Vec::new();
    let mut prev = GENESIS_HASH.to_owned();
    for n in 0..3_i64 {
        let event_id = format!("e{n}");
        let payload = json!({"n": n});
        let digest = audit::chain_hash(&ChainFields {
            prev_hash: &prev,
            event_id: &event_id,
            tenant_id: "t",
            actor: "u",
            action: "act",
            entity_type: "x",
            entity_id: "1",
            ts_ms: n,
            payload: &payload,
        });
        chain.push(AuditEvent {
            event_id,
            tenant_id: "t".into(),
            actor: "u".into(),
            action: "act".into(),
            entity_type: "x".into(),
            entity_id: "1".into(),
            trace_id: "tr".into(),
            ts_ms: n,
            payload,
            prev_hash: prev.clone(),
            hash: digest.clone(),
            account_id: None,
        });
        prev = digest;
    }
    assert!(audit::verify_chain(&chain));
    let mut tampered = chain.clone();
    tampered[1].payload = json!({"n": 99});
    assert!(!audit::verify_chain(&tampered));
    assert!(!audit::verify_chain(&[chain[0].clone(), chain[2].clone()]));
    assert!(!audit::verify_chain(&[
        chain[1].clone(),
        chain[0].clone(),
        chain[2].clone(),
    ]));
}

/// Applies switches by scope; released switches never apply.
#[test]
fn kill_switch_scopes() {
    assert!(switch(KillSwitchScope::Global, None, true).applies_to("a", None));
    assert!(switch(KillSwitchScope::Account, Some("a"), true).applies_to("a", None));
    assert!(!switch(KillSwitchScope::Account, Some("b"), true).applies_to("a", None));
    let strategy_switch = switch(KillSwitchScope::Strategy, Some("my-strat"), true);
    assert!(strategy_switch.applies_to("a", Some("my-strat:v3")));
    assert!(!strategy_switch.applies_to("a", Some("other:v1")));
    let builtin = switch(KillSwitchScope::Strategy, Some("builtin:vwap-band"), true);
    assert!(builtin.applies_to("a", Some("builtin:vwap-band:v0123456789ab")));
    assert!(!builtin.applies_to("a", Some("builtin:other:v0123456789ab")));
    assert!(!strategy_switch.applies_to("a", None));
    assert!(!switch(KillSwitchScope::Global, None, false).applies_to("a", None));
}

/// Builds deployment limits with `max_notional`, 2 positions, a daily
/// loss of 100, the Binance BTC perpetual and leverage 2.
fn consent_limits(max_notional: &str) -> DeploymentLimits {
    DeploymentLimits {
        max_notional: d(max_notional),
        max_open_positions: 2,
        max_daily_loss: d("100"),
        allowed_instruments: vec!["binance:perp:BTCUSDT".into()],
        max_leverage: d("2"),
    }
}

/// Invalidates consent after expiry or any scope change.
#[test]
fn live_consent_binds_scope_and_expiry() {
    let limits = consent_limits("1000");
    let expires = 10_000;
    let consent = LiveConsent {
        consented_at_ms: 1,
        expires_at_ms: expires,
        scope_hash: consent_scope_hash("acct", "binance", "s:v1", &limits, expires),
        actor: "user:u".into(),
    };
    let deployment = Deployment {
        deployment_id: "d".into(),
        tenant_id: "t".into(),
        strategy_version_id: "s:v1".into(),
        account_id: "acct".into(),
        mode: DeploymentMode::AutoLive,
        state: DeploymentState::Enabled,
        limits,
        sizing: SizingModel::new("FIXED_QTY", None, Some(d("1"))).unwrap(),
        created_at_ms: 1,
        updated_at_ms: 1,
        live_consent: Some(consent),
    };
    assert!(deployment.consent_valid("binance", 5_000));
    assert!(!deployment.consent_valid("binance", expires));
    assert!(!deployment.consent_valid("bitget", 5_000));
    let bigger = Deployment {
        limits: consent_limits("2000"),
        ..deployment.clone()
    };
    assert!(!bigger.consent_valid("binance", 5_000));
    let other_version = Deployment {
        strategy_version_id: "s:v2".into(),
        ..deployment
    };
    assert!(!other_version.consent_valid("binance", 5_000));
}

/// Refuses missing, out-of-range or unknown sizing parameters
/// (`test_sizing_validation`, one row per parametrized case).
#[test]
fn sizing_validation() {
    let cases: [(&str, Option<&str>, Option<&str>); 4] = [
        ("RISK_PCT", None, None),
        ("RISK_PCT", Some("9"), None),
        ("FIXED_QTY", None, None),
        ("MARTINGALE", None, None),
    ];
    for (model, risk_pct, fixed_qty) in cases {
        let outcome = SizingModel::new(model, risk_pct.map(d), fixed_qty.map(d));
        let error = outcome.expect_err(model);
        assert_eq!(error.code, ErrorCode::ValidationFailed, "{model}");
    }
}

/// Survives persistence and exposes the primary failure code.
#[test]
fn risk_decision_round_trip() {
    let decision = RiskDecision {
        decision: Decision::Block,
        checks: vec![
            RiskCheckResult {
                check: "a".into(),
                domain: RiskDomain::Mode,
                outcome: CheckOutcome::Pass,
                message: "ok".into(),
                code: None,
                observed: None,
                limit: None,
            },
            RiskCheckResult {
                check: "b".into(),
                domain: RiskDomain::KillSwitch,
                outcome: CheckOutcome::Fail,
                message: "no".into(),
                code: Some(ErrorCode::KillSwitchEngaged),
                observed: None,
                limit: None,
            },
        ],
        policy_version: "p".into(),
        evaluated_at_ms: 5,
        reservation_id: None,
    };
    let again = RiskDecision::from_contract(&decision.to_contract()).unwrap();
    assert_eq!(again, decision);
    assert_eq!(again.primary_code(), ErrorCode::KillSwitchEngaged);
    assert!(!again.allowed());
}

/// Floors, rounds and formats decimals exactly.
///
/// Python's `to_decimal(0.1)` converts a float through its text and
/// refuses booleans; Rust has no float or bool entry point, so the float
/// case parses its shortest text and the bool case has no counterpart.
#[test]
fn decimal_helpers() {
    assert_eq!(
        decimals::floor_to_step(d("0.0199"), d("0.001")).unwrap(),
        d("0.019")
    );
    assert_eq!(
        decimals::round_to_step(d("100.26"), d("0.5")).unwrap(),
        d("100.5")
    );
    assert_eq!(decimals::fmt(decimals::parse("1E+3").unwrap()), "1000");
    assert_eq!(decimals::fmt(d("-0.00")), "0");
    assert!(decimals::is_multiple(d("0.03"), d("0.01")));
    assert!(!decimals::is_multiple(d("0.035"), d("0.01")));
    assert_eq!(decimals::parse(&0.1_f64.to_string()).unwrap(), d("0.1"));
    assert!(decimals::parse("nan").is_err());
}

/// Orders UUIDv7 ids and derives venue-safe client order ids.
#[test]
fn ids_are_ordered_and_venue_safe() {
    let values: Vec<String> = (0..100).map(|_| ids::uuid7(None)).collect();
    let mut sorted = values.clone();
    sorted.sort();
    assert_eq!(values, sorted);
    let cid = ids::client_order_id(&values[0]);
    assert!(cid.len() <= 31 && cid.chars().all(|c| c.is_ascii_alphanumeric()));
    assert_eq!(ids::stable_id("p", &["1"]), ids::stable_id("p", &["1"]));
}
