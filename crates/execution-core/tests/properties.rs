// SPDX-License-Identifier: AGPL-3.0-only
//! Property tests of the state machine, positions, rounding and OMS flows;
//! port of Python `tests/property/test_invariants.py` plus the transition
//! table and idempotent-replay invariants.

mod harness;

use harness::{BTC, PAPER_A, build, d, limit, req, sized, tenant_a};
use joseph_execution_core::decimals;
use joseph_execution_core::domain::orders::{Fill, NewOrder, Order, can_transition, targets};
use joseph_execution_core::domain::positions::Position;
use joseph_execution_core::enums::{
    OrderMode, OrderRole, OrderSide, OrderState, OrderType, TimeInForce,
};
use joseph_execution_core::ports::{TradingAdapter, VenueEvent};
use proptest::prelude::*;
use rust_decimal::Decimal;

/// Returns an ACKNOWLEDGED limit buy of 5 at 100, like the Python fixture.
fn acknowledged_order() -> Order {
    let mut order = Order::draft(
        NewOrder {
            order_id: "o".into(),
            intent_id: "i".into(),
            tenant_id: "t".into(),
            account_id: "a".into(),
            instrument_id: BTC.into(),
            client_order_id: "c".into(),
            mode: OrderMode::Paper,
            role: OrderRole::Primary,
            side: OrderSide::Buy,
            order_type: OrderType::Limit,
            time_in_force: TimeInForce::Gtc,
            quantity_base: Decimal::from(5),
            reduce_only: false,
            limit_price: Some(Decimal::from(100)),
            trigger_price: None,
            trigger_basis: None,
            parent_order_id: None,
            strategy_version_id: None,
            signal_id: None,
        },
        0,
    );
    order.state = OrderState::Acknowledged;
    order
}

/// Builds fill number `n` of `qty` at 100 for order `o`.
fn fill(n: usize, qty: Decimal) -> Fill {
    Fill {
        fill_id: format!("f{n}"),
        order_id: "o".into(),
        account_id: "a".into(),
        instrument_id: BTC.into(),
        exchange_fill_id: format!("x{n}"),
        side: OrderSide::Buy,
        price: Decimal::from(100),
        quantity_base: qty,
        fee: Decimal::ZERO,
        fee_asset: "USD".into(),
        liquidity: "maker".into(),
        ts_ms: i64::try_from(n).unwrap_or(0),
        mode: OrderMode::Paper,
        realized_pnl: Decimal::ZERO,
    }
}

/// Strategy for quantities in [0.001, 5] with three places.
fn quantity() -> impl Strategy<Value = Decimal> {
    (1_i64..=5_000).prop_map(|units| Decimal::new(units, 3))
}

/// Strategy for prices in [1, 200000] with one place.
fn price() -> impl Strategy<Value = Decimal> {
    (10_i64..=2_000_000).prop_map(|units| Decimal::new(units, 1))
}

/// Strategy for any order state.
fn state() -> impl Strategy<Value = OrderState> {
    proptest::sample::select(OrderState::ALL.to_vec())
}

/// One random operation on an order.
#[derive(Debug, Clone)]
enum Op {
    /// Apply a fill of this quantity.
    Fill(Decimal),
    /// Request this state.
    State(OrderState),
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// Keeps filled <= quantity, monotonic versions and absorbing
    /// terminal states under random fills and transitions.
    #[test]
    fn order_invariants_under_random_operations(
        ops in proptest::collection::vec(
            prop_oneof![quantity().prop_map(Op::Fill), state().prop_map(Op::State)],
            0..30,
        )
    ) {
        let mut order = acknowledged_order();
        let mut version = order.version;
        let mut terminal_seen: Option<OrderState> = None;
        for (n, op) in ops.into_iter().enumerate() {
            let now = i64::try_from(n).unwrap_or(0);
            let before = order.clone();
            let is_state = matches!(op, Op::State(_));
            let outcome = match op {
                Op::Fill(qty) => order.apply_fill(&fill(n, qty), now).map(|_| ()),
                Op::State(target) => order.transition(target, now, None),
            };
            if is_state && outcome.is_err() {
                prop_assert_eq!(&order, &before);
            }
            prop_assert!(order.filled_base <= order.quantity_base);
            prop_assert!(order.version >= version);
            version = order.version;
            match terminal_seen {
                Some(state) => prop_assert_eq!(order.state, state),
                None if order.state.is_terminal() => terminal_seen = Some(order.state),
                None => {}
            }
        }
    }

    /// Accepts exactly the transitions listed in the table; a refused
    /// transition leaves the order unchanged.
    #[test]
    fn no_illegal_transitions(from in state(), to in state()) {
        let mut order = acknowledged_order();
        order.state = from;
        let before = order.clone();
        let result = order.transition(to, 1, Some("x"));
        prop_assert_eq!(result.is_ok(), can_transition(from, to));
        prop_assert_eq!(can_transition(from, to), targets(from).contains(&to));
        if from.is_terminal() {
            prop_assert!(result.is_err());
        }
        if result.is_err() {
            prop_assert_eq!(order, before);
        } else {
            prop_assert_eq!(order.state, to);
        }
    }

    /// Applying the same fills twice changes nothing the second time.
    #[test]
    fn fill_replay_is_idempotent(qtys in proptest::collection::vec(quantity(), 1..10)) {
        let mut order = acknowledged_order();
        let fills: Vec<Fill> = qtys.iter().enumerate().map(|(n, q)| fill(n, *q)).collect();
        for (n, f) in fills.iter().enumerate() {
            let _ = order.apply_fill(f, i64::try_from(n).unwrap_or(0));
        }
        let first = order.clone();
        for (n, f) in fills.iter().enumerate() {
            let applied = order.apply_fill(f, i64::try_from(n).unwrap_or(0));
            prop_assert!(matches!(applied, Ok(false)) || applied.is_err());
        }
        prop_assert_eq!(order.filled_base, first.filled_base);
        prop_assert_eq!(order.state, first.state);
    }

    /// Keeps the position equal to the signed sum of fills, with an entry
    /// price exactly when it is open.
    #[test]
    fn position_quantity_equals_signed_fill_sum(
        fills in proptest::collection::vec(
            (proptest::sample::select(vec![OrderSide::Buy, OrderSide::Sell]), quantity(), price()),
            1..25,
        )
    ) {
        let mut pos = Position::flat("t", "a", "x", OrderMode::Paper);
        let mut expected = Decimal::ZERO;
        for (n, (side, qty, px)) in fills.into_iter().enumerate() {
            pos.apply_fill(side, qty, px, Decimal::ZERO, i64::try_from(n).unwrap_or(0), None);
            expected += if side == OrderSide::Buy { qty } else { -qty };
            prop_assert_eq!(pos.signed_qty, expected);
            if pos.signed_qty.is_zero() {
                prop_assert!(pos.entry_price.is_none());
            } else {
                prop_assert!(pos.entry_price.is_some_and(|e| e > Decimal::ZERO));
            }
        }
    }

    /// Never rounds a quantity up when flooring, and rounds to within half
    /// a step.
    #[test]
    fn rounding_never_increases_quantity(
        units in 100_i64..=1_000_000_000,
        step in proptest::sample::select(vec![d("0.001"), d("0.01"), d("0.1"), d("1")]),
    ) {
        let value = Decimal::new(units, 6);
        let floored = decimals::floor_to_step(value, step).unwrap();
        prop_assert!(floored <= value);
        prop_assert!(value - floored < step);
        prop_assert!(decimals::is_multiple(floored, step));
        let rounded = decimals::round_to_step(value, step).unwrap();
        prop_assert!((rounded - value).abs() <= step / Decimal::TWO);
    }
}

/// One random OMS action: `(action, side, size, mark move)`.
fn flow_step() -> impl Strategy<Value = (u8, bool, u32, i64)> {
    (0_u8..4, any::<bool>(), 1_u32..=5, -300_i64..=300)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Keeps reservations non-negative and released for terminal orders,
    /// filled <= quantity, and the local position equal to the signed
    /// fill sum and to the simulator's position under random flows.
    #[test]
    fn oms_random_flows_keep_reservations_and_positions_consistent(
        steps in proptest::collection::vec(flow_step(), 1..12)
    ) {
        let h = build();
        let tenant = tenant_a();
        for (n, (action, buy, size, moved)) in steps.into_iter().enumerate() {
            let qty = format!("0.00{size}");
            let side = if buy { OrderSide::Buy } else { OrderSide::Sell };
            let request = match action {
                0 => {
                    let mut r = sized(req(), &qty);
                    r.side = side;
                    r
                }
                1 => {
                    let mut r = sized(limit(if buy { "94000" } else { "96000" }), &qty);
                    r.side = side;
                    r
                }
                2 => {
                    let working: Vec<_> = h
                        .oms
                        .list_orders(&tenant, None, &[])
                        .unwrap()
                        .into_iter()
                        .filter(|o| o.state.is_working())
                        .collect();
                    if let Some(first) = working.first() {
                        h.oms.cancel_order(&tenant, &first.order_id).unwrap();
                    }
                    continue;
                }
                _ => {
                    h.set_mark(BTC, &(95_000 + moved * 10).to_string());
                    h.pump();
                    continue;
                }
            };
            h.oms.submit_intent(&tenant, &request, &format!("k{n}"), None, None).unwrap();
            let (orders, reserved, fills, local) = h.with_uow(|uow| {
                let orders = uow.orders().list(&joseph_execution_core::ports::OrderQuery {
                    tenant_id: Some("tenant-a".into()),
                    ..Default::default()
                });
                let reserved: Vec<_> = orders
                    .iter()
                    .map(|o| (o.state, uow.reservations().active_for_order(&o.order_id)))
                    .collect();
                (
                    orders,
                    reserved,
                    uow.fills().list("tenant-a", None, None, 500),
                    uow.positions().get(PAPER_A, BTC, OrderMode::Paper),
                )
            });
            prop_assert!(h.with_uow(|uow| uow.reservations().active_total(PAPER_A, None)) >= Decimal::ZERO);
            for order in &orders {
                prop_assert!(order.filled_base <= order.quantity_base);
            }
            for (state, reservation) in reserved {
                if state.is_terminal() {
                    prop_assert!(reservation.is_none());
                }
            }
            let net: Decimal = fills
                .iter()
                .map(|f| if f.side == OrderSide::Buy { f.quantity_base } else { -f.quantity_base })
                .sum();
            prop_assert_eq!(local.map_or(Decimal::ZERO, |p| p.signed_qty), net);
        }
        let venue = h.paper.list_positions(PAPER_A).unwrap();
        let venue_qty = venue.first().map_or(Decimal::ZERO, |p| p.signed_qty);
        let local = h.with_uow(|uow| uow.positions().get(PAPER_A, BTC, OrderMode::Paper));
        prop_assert_eq!(local.map_or(Decimal::ZERO, |p| p.signed_qty), venue_qty);
    }

    /// Re-applying an already applied event batch changes nothing.
    #[test]
    fn venue_event_replay_is_idempotent(marks in proptest::collection::vec(93_000_i64..=97_000, 1..6)) {
        let h = build();
        let tenant = tenant_a();
        h.oms.submit_intent(&tenant, &sized(limit("94000"), "0.020"), "buy", None, None).unwrap();
        h.oms.submit_intent(&tenant, &sized(req(), "0.010"), "mkt", None, None).unwrap();
        let mut seen: Vec<VenueEvent> = Vec::new();
        for mark in marks {
            h.set_mark(BTC, &mark.to_string());
            h.paper.tick();
            let events = h.paper.drain_events(PAPER_A);
            h.oms.apply_venue_events(PAPER_A, &events).unwrap();
            seen.extend(events);
        }
        let before = h.db();
        let changed = h.oms.apply_venue_events(PAPER_A, &seen).unwrap();
        prop_assert_eq!(changed, 0);
        let after = h.db();
        let orders = |s: &joseph_execution_core::memory::MemoryState| {
            joseph_execution_core::ports::OrderRepository::list(s, &Default::default())
        };
        prop_assert_eq!(orders(&before), orders(&after));
    }
}
