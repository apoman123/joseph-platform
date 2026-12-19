// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Joseph's tests of the broker emulator's rules: each order type on the
//! intrabar path, gaps, the fill-limits assumption, slippage, OCA groups,
//! pyramiding, entry rules, sizing, commission, margin calls, every
//! `strategy.risk.*` rule, currency conversion, the bar magnifier and
//! trailing stops. Expected values are worked by hand in the comments.

use joseph_backtest::{
    Bar, BarInput, Broker, CloseArgs, CloseEntriesRule, Command, CommissionType, Direction,
    EntryArgs, ExitArgs, LossLimit, MARGIN_CALL, OcaType, Props, QtyType, RISK_MANAGEMENT,
    RiskRule, run,
};

/// Milliseconds in a day.
const DAY: i64 = 86_400_000;

/// Returns daily bars from `(open, high, low, close)` tuples.
fn bars(prices: &[(f64, f64, f64, f64)]) -> Vec<Bar> {
    prices
        .iter()
        .enumerate()
        .map(|(i, &(o, h, l, c))| Bar::new(i as i64 * DAY, o, h, l, c, 1.0))
        .collect()
}

/// Runs `bars` through a broker with `props`, starting a session on every
/// bar; `orders(i, broker)` acts on bar `i`'s close.
fn drive(bars: &[Bar], props: Props, mut orders: impl FnMut(usize, &mut Broker)) -> Broker {
    let mut broker = Broker::new(props);
    for (i, bar) in bars.iter().enumerate() {
        broker.new_day();
        broker.open_bar(i, bar);
        orders(i, &mut broker);
        broker.close_bar(bar);
    }
    broker
}

/// Returns `(bar, price)` of every fill.
fn fills(broker: &Broker) -> Vec<(usize, f64)> {
    broker.fills.iter().map(|f| (f.bar, f.price)).collect()
}

/// Returns whether `a` and `b` agree to 1e-9.
fn close_to(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// Returns a one-contract `strategy.order` going `direction`.
fn order(direction: Direction) -> EntryArgs {
    EntryArgs::new("O", direction).qty(1.0)
}

/// Returns the fill of `args` placed on a flat bar at 100 and filled
/// against `bar`.
fn fill_against(args: &EntryArgs, bar: (f64, f64, f64, f64), props: Props) -> Vec<(usize, f64)> {
    let data = bars(&[(100.0, 100.0, 100.0, 100.0), bar]);
    let args = args.clone();
    fills(&drive(&data, props, |i, b| {
        if i == 0 {
            b.order(&args);
        }
    }))
}

/// Each order type fills where the path O → H → L → C meets it.
#[test]
fn order_types_fill_on_the_intrabar_path() {
    // |104 − 100| ≤ |100 − 95|: the path is 100 → 104 → 95 → 101.
    let bar = (100.0, 104.0, 95.0, 101.0);
    let props = Props::default;
    assert_eq!(
        fill_against(&order(Direction::Long), bar, props()),
        [(1, 100.0)]
    );
    assert_eq!(
        fill_against(&order(Direction::Long).limit(97.0), bar, props()),
        [(1, 97.0)]
    );
    assert_eq!(
        fill_against(&order(Direction::Short).limit(103.0), bar, props()),
        [(1, 103.0)]
    );
    assert_eq!(
        fill_against(&order(Direction::Long).stop(102.0), bar, props()),
        [(1, 102.0)]
    );
    assert_eq!(
        fill_against(&order(Direction::Short).stop(96.0), bar, props()),
        [(1, 96.0)]
    );
    // Stop-limit: the stop trades at 103 on the way up, then the limit at
    // 102 fills on the way down.
    let stop_limit = order(Direction::Long).stop(103.0).limit(102.0);
    assert_eq!(fill_against(&stop_limit, bar, props()), [(1, 102.0)]);
    // A limit nothing reaches waits.
    assert!(fill_against(&order(Direction::Long).limit(90.0), bar, props()).is_empty());
}

/// A gap through a level fills at the open: better for a limit, worse for
/// a stop.
#[test]
fn gaps_fill_at_the_open() {
    let down = (90.0, 92.0, 89.0, 91.0);
    let props = Props::default;
    assert_eq!(
        fill_against(&order(Direction::Long).limit(97.0), down, props()),
        [(1, 90.0)]
    );
    assert_eq!(
        fill_against(&order(Direction::Short).stop(96.0), down, props()),
        [(1, 90.0)]
    );
    let up = (105.0, 106.0, 104.0, 105.0);
    assert_eq!(
        fill_against(&order(Direction::Long).stop(102.0), up, props()),
        [(1, 105.0)]
    );
    assert_eq!(
        fill_against(&order(Direction::Short).limit(103.0), up, props()),
        [(1, 105.0)]
    );
}

/// With `backtest_fill_limits_assumption`, a touch doesn't fill; going past
/// fills at the limit.
#[test]
fn fill_limits_assumption_needs_price_past_the_limit() {
    let props = || Props {
        mintick: 1.0,
        fill_limits_assumption: 2,
        ..Props::default()
    };
    let buy = order(Direction::Long).limit(95.0);
    assert!(fill_against(&buy, (100.0, 100.0, 95.0, 96.0), props()).is_empty());
    assert!(fill_against(&buy, (100.0, 100.0, 94.0, 96.0), props()).is_empty());
    assert_eq!(
        fill_against(&buy, (100.0, 100.0, 93.0, 96.0), props()),
        [(1, 95.0)]
    );
    // Without it, a touch fills.
    assert_eq!(
        fill_against(&buy, (100.0, 100.0, 95.0, 96.0), Props::default()),
        [(1, 95.0)]
    );
}

/// Slippage applies to market and stop fills, never to limits or targets.
#[test]
fn slippage_applies_to_market_and_stop_fills() {
    let props = || Props {
        mintick: 0.5,
        slippage: 2,
        ..Props::default()
    };
    let bar = (100.0, 104.0, 95.0, 101.0);
    assert_eq!(
        fill_against(&order(Direction::Long), bar, props()),
        [(1, 101.0)]
    );
    assert_eq!(
        fill_against(&order(Direction::Long).stop(102.0), bar, props()),
        [(1, 103.0)]
    );
    assert_eq!(
        fill_against(&order(Direction::Long).limit(97.0), bar, props()),
        [(1, 97.0)]
    );
    // An exit's stop slips against the position; its target doesn't.
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 94.0, 95.0),
    ]);
    let b = drive(&data, props(), |i, b| {
        if i == 0 {
            b.entry(&EntryArgs::new("L", Direction::Long));
            b.exit(&ExitArgs::new("X", "L").stop(96.0).limit(110.0));
        }
    });
    assert_eq!(b.trades[0].entry_price, 101.0);
    assert_eq!(b.trades[0].exit_price, 95.0);
}

/// `process_orders_on_close` fills at the signal bar's close; without it,
/// `immediately` does so for a close.
#[test]
fn closes_fill_at_the_close_when_asked() {
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (101.0, 103.0, 100.0, 102.0),
        (104.0, 104.0, 104.0, 104.0),
    ]);
    let b = drive(&data, Props::default(), |i, b| {
        if i == 0 {
            b.entry(&EntryArgs::new("L", Direction::Long));
        }
        if i == 1 {
            b.close(&CloseArgs {
                immediately: true,
                ..CloseArgs::new("L")
            });
        }
    });
    assert_eq!(fills(&b), [(1, 101.0), (1, 102.0)]);
    let on_close = Props {
        process_orders_on_close: true,
        ..Props::default()
    };
    let b = drive(&data, on_close, |i, b| {
        if i == 0 {
            b.entry(&EntryArgs::new("L", Direction::Long));
        }
    });
    assert_eq!(fills(&b), [(0, 100.0)]);
}

/// OCA `none` leaves the group alone, `cancel` cancels it, `reduce` shrinks
/// it by the filled quantity.
#[test]
fn oca_groups() {
    let data = bars(&[(100.0, 100.0, 100.0, 100.0), (100.0, 100.0, 90.0, 92.0)]);
    let run_group = |kind: OcaType| {
        drive(&data, Props::default(), |i, b| {
            if i == 0 {
                b.order(
                    &EntryArgs::new("A", Direction::Long)
                        .qty(1.0)
                        .limit(97.0)
                        .oca("g", kind),
                );
                b.order(
                    &EntryArgs::new("B", Direction::Long)
                        .qty(3.0)
                        .limit(95.0)
                        .oca("g", kind),
                );
            }
        })
    };
    let quantities = |b: &Broker| b.fills.iter().map(|f| f.qty).collect::<Vec<_>>();
    assert_eq!(quantities(&run_group(OcaType::None)), [1.0, 3.0]);
    assert_eq!(quantities(&run_group(OcaType::Cancel)), [1.0]);
    assert_eq!(quantities(&run_group(OcaType::Reduce)), [1.0, 2.0]);
}

/// `pyramiding` caps same-direction entries; `strategy.order` ignores it.
#[test]
fn pyramiding_caps_entries_but_not_orders() {
    let data = bars(&[(100.0, 100.0, 100.0, 100.0); 6]);
    let props = Props {
        pyramiding: 3,
        ..Props::default()
    };
    let b = drive(&data, props, |_, b| {
        b.entry(&EntryArgs::new("L", Direction::Long))
    });
    assert_eq!(b.lots.len(), 3);
    let b = drive(&data, Props::default(), |_, b| {
        b.order(&EntryArgs::new("O", Direction::Long))
    });
    assert_eq!(b.lots.len(), 5);
}

/// `strategy.order` against the position nets, then opens the rest.
#[test]
fn an_order_against_the_position_nets_first() {
    let data = bars(&[(100.0, 100.0, 100.0, 100.0); 3]);
    let b = drive(&data, Props::default(), |i, b| match i {
        0 => b.order(&EntryArgs::new("A", Direction::Long).qty(2.0)),
        1 => b.order(&EntryArgs::new("B", Direction::Short).qty(5.0)),
        _ => {}
    });
    assert_eq!(b.trades.len(), 1);
    assert_eq!(b.trades[0].qty, 2.0);
    assert_eq!(b.position_size(), -3.0);
    assert_eq!(b.fills[2].reversal_close, Some(1));
}

/// Partial closes and exits by quantity and percent; `close_entries_rule`
/// decides which entry goes first.
#[test]
fn partial_closes_and_the_close_entries_rule() {
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (110.0, 110.0, 110.0, 110.0),
        (110.0, 110.0, 110.0, 110.0),
        (120.0, 120.0, 120.0, 120.0),
    ]);
    for (rule, first_closed) in [(CloseEntriesRule::Fifo, "A"), (CloseEntriesRule::Any, "B")] {
        let props = Props {
            pyramiding: 2,
            close_entries_rule: rule,
            ..Props::default()
        };
        let b = drive(&data, props, |i, b| match i {
            0 => b.entry(&EntryArgs::new("A", Direction::Long).qty(4.0)),
            1 => b.entry(&EntryArgs::new("B", Direction::Long).qty(4.0)),
            3 => b.close(&CloseArgs {
                qty_percent: Some(50.0),
                ..CloseArgs::new("B")
            }),
            _ => {}
        });
        assert_eq!(b.trades.len(), 1, "{rule:?}");
        assert_eq!(
            (b.trades[0].entry_id.as_str(), b.trades[0].qty),
            (first_closed, 2.0)
        );
        assert_eq!(b.trades[0].exit_id, "Close entry(s) order B");
        assert_eq!(b.position_size(), 6.0);
    }
    // An exit by quantity closes that many of the entry.
    let b = drive(&data, Props::default(), |i, b| {
        if i == 0 {
            b.entry(&EntryArgs::new("A", Direction::Long).qty(3.0));
            b.exit(&ExitArgs::new("X", "A").qty(1.0).limit(105.0));
        }
    });
    assert_eq!(b.trades.len(), 1);
    assert_eq!((b.trades[0].qty, b.trades[0].exit_price), (1.0, 110.0));
    assert_eq!(b.position_size(), 2.0);
}

/// `close_all`, `cancel` and `cancel_all`.
#[test]
fn close_all_and_cancels() {
    let data = bars(&[(100.0, 100.0, 100.0, 100.0); 4]);
    let props = Props {
        pyramiding: 2,
        ..Props::default()
    };
    let b = drive(&data, props, |i, b| match i {
        0 => {
            b.entry(&EntryArgs::new("A", Direction::Long));
            b.entry(&EntryArgs::new("B", Direction::Long));
        }
        1 => {
            b.entry(&EntryArgs::new("C", Direction::Long).limit(90.0));
            b.exit(&ExitArgs::new("X", "A").limit(120.0));
            b.apply(&Command::Cancel { id: "C".to_owned() });
            assert_eq!(b.pending.len(), 1);
            b.apply(&Command::CancelAll);
            assert!(b.pending.is_empty());
            b.close_all(&Default::default());
        }
        _ => {}
    });
    assert!(b.lots.is_empty());
    assert_eq!(b.trades.len(), 2);
    assert!(
        b.trades
            .iter()
            .all(|t| t.exit_id == "Close entry(s) order all")
    );
}

/// Default sizes from cash and percent of equity, rounded down to the
/// minimum quantity, with room left for each commission type.
#[test]
fn default_sizes() {
    let broker = |qty_type, qty_value, commission_type, commission_value| {
        Broker::new(Props {
            initial_capital: 1000.0,
            qty_type,
            qty_value,
            commission_type,
            commission_value,
            min_qty: 1.0,
            ..Props::default()
        })
    };
    let fixed = broker(QtyType::Fixed, 2.5, CommissionType::Percent, 0.0);
    assert_eq!(fixed.default_qty(10.0), 2.5, "fixed sizes are not rounded");
    let cash = broker(QtyType::Cash, 1000.0, CommissionType::Percent, 0.0);
    assert_eq!(cash.default_qty(100.0), 10.0);
    assert_eq!(cash.default_qty(30.0), 33.0);
    // 50% of 1,000 = 500: per contract 500 / (10 + 1) = 45.45 → 45.
    let per_contract = broker(
        QtyType::PercentOfEquity,
        50.0,
        CommissionType::CashPerContract,
        1.0,
    );
    assert_eq!(per_contract.default_qty(10.0), 45.0);
    // Per order (500 − 5) / 10 = 49.5 → 49.
    let per_order = broker(
        QtyType::PercentOfEquity,
        50.0,
        CommissionType::CashPerOrder,
        5.0,
    );
    assert_eq!(per_order.default_qty(10.0), 49.0);
    // Percent 500 / (10 × 1.01) = 49.5 → 49.
    let percent = broker(QtyType::PercentOfEquity, 50.0, CommissionType::Percent, 1.0);
    assert_eq!(percent.default_qty(10.0), 49.0);
}

/// Commission per contract and per order, on entry and exit.
#[test]
fn commission_per_contract_and_per_order() {
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (110.0, 110.0, 110.0, 110.0),
    ]);
    let trade = |commission_type, commission_value| {
        let props = Props {
            commission_type,
            commission_value,
            ..Props::default()
        };
        drive(&data, props, |i, b| match i {
            0 => b.entry(&EntryArgs::new("L", Direction::Long).qty(3.0)),
            1 => b.close(&CloseArgs::new("L")),
            _ => {}
        })
        .trades[0]
            .clone()
    };
    let per_contract = trade(CommissionType::CashPerContract, 0.5);
    assert_eq!(per_contract.commission, 3.0);
    assert_eq!(per_contract.pnl, 30.0 - 3.0);
    let per_order = trade(CommissionType::CashPerOrder, 2.0);
    assert_eq!(per_order.commission, 4.0);
    assert_eq!(per_order.pnl, 30.0 - 4.0);
}

/// A leveraged long is margin-called at its liquidation price's side.
#[test]
fn a_leveraged_long_is_margin_called() {
    // 15 contracts at 100 on 1,000 with 50% margin: margin 750.
    let props = Props {
        initial_capital: 1000.0,
        margin_long: 50.0,
        min_qty: 1.0,
        ..Props::default()
    };
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (70.0, 72.0, 60.0, 65.0),
    ]);
    let mut liquidation = None;
    let b = drive(&data, props, |i, b| {
        if i == 0 {
            b.entry(&EntryArgs::new("L", Direction::Long).qty(15.0));
        }
        if i == 1 {
            liquidation = b.liquidation_price();
        }
    });
    // Equity 1,000 + (p − 100) × 15 equals margin 7.5 p at p = 66.67.
    assert!(close_to(liquidation.unwrap(), 500.0 / 7.5));
    // At 60 funds are 400 − 450 = −50 → loss 100 → cover 1.67 → 1 → × 4.
    assert_eq!(b.margin_calls, [4.0]);
    let call = &b.trades[0];
    assert_eq!(
        (call.exit_id.as_str(), call.qty, call.exit_price),
        (MARGIN_CALL, 4.0, 60.0)
    );
    assert_eq!(call.pnl, -160.0);
    assert_eq!(b.position_size(), 11.0);
}

/// A margin call whose covering quantity rounds below one step liquidates
/// the whole position, as TradingView does.
#[test]
fn a_margin_call_that_cannot_cover_one_step_closes_everything() {
    // Short 10 at 100 on 1,000 with 100% margin: funds are exactly 0.
    let props = Props {
        initial_capital: 1000.0,
        min_qty: 1.0,
        ..Props::default()
    };
    let data = bars(&[(100.0, 100.0, 100.0, 100.0), (100.0, 100.01, 100.0, 100.01)]);
    let b = drive(&data, props, |i, b| {
        if i == 0 {
            b.entry(&EntryArgs::new("S", Direction::Short).qty(10.0));
        }
    });
    // At 100.01 funds are 999.9 - 1,000.1 = -0.2; cover 0.002 truncates
    // to 0 at step 1, so the whole 10-contract position is liquidated.
    assert_eq!(b.margin_calls, [10.0]);
    assert_eq!(b.position_size(), 0.0);
    let call = &b.trades[0];
    assert_eq!(
        (call.exit_id.as_str(), call.qty, call.exit_price),
        (MARGIN_CALL, 10.0, 100.01)
    );
    assert!(close_to(call.pnl, -0.1));
}

/// A reversal whose new position's margin does not fit the equity left
/// behind by the close is rejected whole, as TradingView does: the
/// position is kept instead of being closed and left open.
#[test]
fn a_reversal_that_cannot_be_afforded_keeps_the_position() {
    // Short 10 at 100 on 2,000: a rise to 105 leaves 1,950 equity and
    // 900 available — no margin call — but a 20-long reversal needs
    // 2,100, more than the 1,950 the close leaves behind.
    let props = Props {
        initial_capital: 2000.0,
        min_qty: 0.0,
        ..Props::default()
    };
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 105.0, 100.0, 105.0),
        (105.0, 105.0, 100.0, 105.0),
    ]);
    let b = drive(&data, props, |i, b| match i {
        0 => b.entry(&EntryArgs::new("S", Direction::Short).qty(10.0)),
        2 => b.entry(&EntryArgs::new("L", Direction::Long).qty(20.0)),
        _ => {}
    });
    assert_eq!(b.position_size(), -10.0);
    assert!(b.trades.is_empty());
    assert!(b.margin_calls.is_empty());
}

/// The ETH parity diagnosis' trade-2 geometry: a reversal sized at
/// placement whose fill bar opens one tick above the signal close is
/// rejected by the margin check and the position is kept — no fills on
/// that bar, no trade, no margin call. The live ETH run rejected its
/// golden-cross reversal exactly so: the 1997.08 fill was one tick
/// above the 1997.07 signal close, need 9794.479 against have 9794.457,
/// a +0.0218 gap over the ~1e-5 epsilon — and all 20 ETH rejections
/// were such tick-scale knife-edges. TradingView flipped on its own
/// K-lines there; the engine stayed TV-faithful and BTC-locked.
#[test]
fn a_reversal_filled_a_tick_above_the_signal_close_is_rejected() {
    // Short 10 at 100 on 2,000: the short ties up 1,000, so a tick up
    // triggers no margin call. At bar 1's close of 100 the reversal is
    // sized now — TradingView sizes at placement, not at the fill —
    // 100% of the 2,000 equity at 100 gives 20 contracts. Bar 2 opens
    // one tick (0.01) above that close: need 20 * 100.01 = 2,000.20
    // against have 2,000 - 10 * 0.01 = 1,999.90 (the short marked one
    // tick up), a +0.30 gap over the ~2e-6 epsilon — rejected whole.
    let props = Props {
        initial_capital: 2000.0,
        qty_type: QtyType::PercentOfEquity,
        qty_value: 100.0,
        min_qty: 0.0,
        ..Props::default()
    };
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (100.01, 100.01, 100.01, 100.01),
    ]);
    let b = drive(&data, props.clone(), |i, b| match i {
        0 => b.entry(&EntryArgs::new("S", Direction::Short).qty(10.0)),
        1 => b.entry(&EntryArgs::new("L", Direction::Long)),
        _ => {}
    });
    // Only the short's fill at bar 1's open; bar 2 fills nothing and
    // the position is kept.
    assert_eq!(fills(&b), [(1, 100.0)]);
    assert_eq!(b.position_size(), -10.0);
    assert!(b.trades.is_empty());
    assert!(b.margin_calls.is_empty());

    // The same geometry with the reversal bar opening at the signal
    // close — no tick — passes the check exactly (need 2,000 equals
    // have 2,000) and reverses: the one tick is the only difference.
    let flat = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
    ]);
    let b = drive(&flat, props, |i, b| match i {
        0 => b.entry(&EntryArgs::new("S", Direction::Short).qty(10.0)),
        1 => b.entry(&EntryArgs::new("L", Direction::Long)),
        _ => {}
    });
    assert_eq!(fills(&b), [(1, 100.0), (2, 100.0), (2, 100.0)]);
    assert_eq!(b.position_size(), 20.0);
    assert_eq!(b.trades.len(), 1);
    assert!(b.margin_calls.is_empty());
}

/// The BTC parity diagnosis' 2026-11-22 geometry: a reversal riding a
/// multi-dollar gap-up is rejected, matching the TradingView record —
/// the fixture holds no entry at 10:00 because TV rejected the same
/// reversal. The 09:00 bar closed 61,119.99 and the 10:00 bar opened
/// 61,122.98, a $2.99 gap-up; the check there failed by +0.688 while
/// the run's other 184 reversals passed. Unlike the ETH knife-edge,
/// this gap is real money, not a tick — the engine is TV-faithful and
/// locked 319/319, so do not loosen it without TV bar-level evidence.
#[test]
fn a_reversal_riding_a_dollar_gap_up_is_rejected() {
    // Short 0.1 at 59,000 on 11,800: the short ties up 5,900, so the
    // gap-up open triggers no margin call. At bar 1's close of 59,000
    // the reversal is sized now: 100% of the 11,800 equity at 59,000
    // gives 0.2 contracts. Bar 2 gaps up $2.99 to 59,002.99: need
    // 0.2 * 59,002.99 = 11,800.598 against have 11,800 - 0.1 * 2.99
    // = 11,799.701, a +0.897 gap over the ~1e-5 epsilon — rejected
    // whole, the short kept.
    let props = Props {
        initial_capital: 11_800.0,
        qty_type: QtyType::PercentOfEquity,
        qty_value: 100.0,
        min_qty: 0.0,
        ..Props::default()
    };
    let data = bars(&[
        (59_000.0, 59_000.0, 59_000.0, 59_000.0),
        (59_000.0, 59_000.0, 59_000.0, 59_000.0),
        (59_002.99, 59_002.99, 59_002.99, 59_002.99),
    ]);
    let b = drive(&data, props.clone(), |i, b| match i {
        0 => b.entry(&EntryArgs::new("S", Direction::Short).qty(0.1)),
        1 => b.entry(&EntryArgs::new("L", Direction::Long)),
        _ => {}
    });
    // Only the short's fill at bar 1's open; the gap-up bar fills
    // nothing and the position is kept.
    assert_eq!(fills(&b), [(1, 59_000.0)]);
    assert_eq!(b.position_size(), -0.1);
    assert!(b.trades.is_empty());
    assert!(b.margin_calls.is_empty());

    // The same bars without the gap — the reversal bar opening at the
    // signal close — passes exactly and reverses: the $2.99 gap-up is
    // the only difference.
    let flat = bars(&[
        (59_000.0, 59_000.0, 59_000.0, 59_000.0),
        (59_000.0, 59_000.0, 59_000.0, 59_000.0),
        (59_000.0, 59_000.0, 59_000.0, 59_000.0),
    ]);
    let b = drive(&flat, props, |i, b| match i {
        0 => b.entry(&EntryArgs::new("S", Direction::Short).qty(0.1)),
        1 => b.entry(&EntryArgs::new("L", Direction::Long)),
        _ => {}
    });
    assert_eq!(fills(&b), [(1, 59_000.0), (2, 59_000.0), (2, 59_000.0)]);
    assert_eq!(b.position_size(), 0.2);
    assert_eq!(b.trades.len(), 1);
    assert!(b.margin_calls.is_empty());
}

/// `max_drawdown` closes everything and stops trading for good, in money
/// or percent of peak equity.
#[test]
fn max_drawdown_stops_trading() {
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 101.0, 94.0, 99.0),
        (99.0, 99.0, 99.0, 99.0),
        (99.0, 99.0, 99.0, 99.0),
    ]);
    for limit in [
        LossLimit {
            value: 50.0,
            percent: false,
        },
        LossLimit {
            value: 5.0,
            percent: true,
        },
    ] {
        let props = Props {
            initial_capital: 1000.0,
            ..Props::default()
        };
        let b = drive(&data, props, |i, b| {
            b.apply(&Command::Risk(RiskRule::MaxDrawdown { limit }));
            if i == 0 || i == 2 {
                b.entry(&EntryArgs::new("L", Direction::Long).qty(10.0));
            }
        });
        // At the low, 94, equity is 940: 60 (6%) under the 1,000 peak.
        let t = &b.trades[0];
        assert_eq!(
            (t.exit_id.as_str(), t.exit_price, t.exit_bar),
            (RISK_MANAGEMENT, 94.0, 1)
        );
        assert!(b.risk.stopped);
        assert_eq!(b.trades.len(), 1, "no entry after the stop");
        assert!(b.lots.is_empty());
    }
}

/// `max_intraday_loss` stops the session; the next session trades again.
#[test]
fn max_intraday_loss_stops_the_session() {
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 96.0, 97.0),
        (97.0, 97.0, 97.0, 97.0),
        (97.0, 97.0, 97.0, 97.0),
    ]);
    let props = Props {
        initial_capital: 1000.0,
        ..Props::default()
    };
    let mut halted = Vec::new();
    let b = drive(&data, props, |i, b| {
        b.apply(&Command::Risk(RiskRule::MaxIntradayLoss {
            limit: LossLimit {
                value: 30.0,
                percent: false,
            },
        }));
        halted.push(b.halted());
        let qty = if i == 0 { 10.0 } else { 5.0 };
        if i <= 2 {
            b.entry(&EntryArgs::new("L", Direction::Long).qty(qty));
        }
    });
    // Bar 1 falls to 96: 40 under the day's 1,000 peak → closed at 96.
    assert_eq!(b.trades[0].exit_id, RISK_MANAGEMENT);
    assert_eq!(b.trades[0].exit_price, 96.0);
    assert_eq!(halted, [false, true, false, false]);
    // Bar 1's entry was refused; bar 2's fills on bar 3 (5 contracts: the
    // 960 left can't pay for 10 at 97).
    assert_eq!(b.lots.len(), 1);
    assert_eq!((b.lots[0].bar, b.lots[0].qty), (3, 5.0));
    assert!(!b.risk.stopped);
}

/// `max_intraday_filled_orders` stops the session after that many fills.
#[test]
fn max_intraday_filled_orders_stops_the_session() {
    let data = bars(&[(100.0, 100.0, 100.0, 100.0); 4]);
    let mut halted = Vec::new();
    let b = drive(&data, Props::default(), |i, b| {
        b.apply(&Command::Risk(RiskRule::MaxIntradayFilledOrders {
            count: 2,
        }));
        halted.push(b.halted());
        if i < 3 {
            b.order(&EntryArgs::new("O", Direction::Long).qty(1.0));
            b.order(&EntryArgs::new("P", Direction::Long).qty(1.0));
        }
    });
    // Both orders fill at the open tick, reaching the limit: the position
    // is closed at once and the session's later orders are refused. The
    // next session trades again.
    let ids: Vec<&str> = b.fills.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, ["O", "P", RISK_MANAGEMENT, "O", "P", RISK_MANAGEMENT]);
    assert_eq!(halted, [false, true, false, true]);
    assert!(!b.risk.stopped);
}

/// `max_cons_loss_days` stops trading after that many losing sessions.
#[test]
fn max_cons_loss_days_stops_trading() {
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 98.0, 98.0),
        (98.0, 98.0, 96.0, 96.0),
        (96.0, 97.0, 95.0, 96.0),
        (96.0, 97.0, 95.0, 96.0),
    ]);
    let b = drive(&data, Props::default(), |i, b| {
        b.apply(&Command::Risk(RiskRule::MaxConsLossDays { count: 2 }));
        if i == 0 {
            b.entry(&EntryArgs::new("L", Direction::Long));
        }
    });
    // Sessions 1 and 2 lose; session 3 opens with two losing days and the
    // position is closed at its open.
    assert_eq!(b.risk.loss_days(), 2);
    let t = &b.trades[0];
    assert_eq!(
        (t.exit_id.as_str(), t.exit_bar, t.exit_price),
        (RISK_MANAGEMENT, 3, 96.0)
    );
    assert!(b.risk.stopped);
}

/// `max_position_size` trims entries to the cap.
#[test]
fn max_position_size_trims_entries() {
    let data = bars(&[(100.0, 100.0, 100.0, 100.0); 4]);
    let props = Props {
        pyramiding: 3,
        ..Props::default()
    };
    let b = drive(&data, props, |_, b| {
        b.apply(&Command::Risk(RiskRule::MaxPositionSize { contracts: 2.0 }));
        b.entry(&EntryArgs::new("L", Direction::Long).qty(5.0));
    });
    assert_eq!(b.position_size(), 2.0);
    assert_eq!(b.lots.len(), 1);
}

/// `allow_entry_in`: entries the other way only close the position.
#[test]
fn allow_entry_in_short_only() {
    let data = bars(&[(100.0, 100.0, 100.0, 100.0); 5]);
    let b = drive(&data, Props::default(), |i, b| {
        b.apply(&Command::Risk(RiskRule::AllowEntryIn {
            direction: Some(Direction::Short),
        }));
        match i {
            0 => b.entry(&EntryArgs::new("L", Direction::Long)),
            1 => b.entry(&EntryArgs::new("S", Direction::Short)),
            2 => b.entry(&EntryArgs::new("L", Direction::Long)),
            _ => {}
        }
    });
    let ids: Vec<(&str, bool)> = b.fills.iter().map(|f| (f.id.as_str(), f.exit)).collect();
    assert_eq!(ids, [("S", false), ("L", true)]);
    assert!(b.lots.is_empty());
}

/// Money converts to the account currency through the host's rate.
#[test]
fn money_converts_through_the_fx_rate() {
    let inputs: Vec<BarInput> = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (110.0, 110.0, 110.0, 110.0),
        (110.0, 110.0, 110.0, 110.0),
    ])
    .into_iter()
    .map(|bar| BarInput {
        fx_rate: 2.0,
        ..BarInput::from(bar)
    })
    .collect();
    let props = Props {
        initial_capital: 10_000.0,
        qty_type: QtyType::Cash,
        qty_value: 1000.0,
        commission_value: 0.1,
        ..Props::default()
    };
    let ran = run(props, &inputs, |ctx| match ctx.index() {
        0 => ctx.send(Command::Entry(EntryArgs::new("L", Direction::Long))),
        1 => ctx.send(Command::Close(CloseArgs::new("L"))),
        _ => {}
    });
    let b = &ran.broker;
    // 1,000 of account currency at 100 × 2 per contract = 5 contracts.
    let t = &b.trades[0];
    assert_eq!(t.qty, 5.0);
    // Gross (110 − 100) × 5 × 2 = 100; commission 0.1% of 1,000 and 1,100.
    assert!(close_to(t.commission, 1.0 + 1.1));
    assert!(close_to(t.pnl, 100.0 - 2.1));
    assert!(close_to(t.entry_value, 1000.0));
    assert_eq!(b.convert_to_account(10.0), 20.0);
    assert_eq!(b.convert_to_symbol(20.0), 10.0);
    // While open, bar 1's equity marks 5 contracts at the same price.
    assert!(close_to(b.equity[1], 10_000.0));
}

/// The bar magnifier fills along lower-timeframe bars, with gaps between
/// them, in both the plain and the fill-group paths.
#[test]
fn the_bar_magnifier_follows_lower_bars() {
    // The chart bar's own path (tie → high first) reaches the 105 target;
    // its lower bars show the fall to the 95 stop came first.
    let chart = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 106.0, 94.0, 100.0),
    ]);
    let lower = [
        Bar::new(2 * DAY, 100.0, 101.0, 94.0, 95.0, 1.0),
        Bar::new(2 * DAY + DAY / 2, 95.0, 106.0, 95.0, 100.0, 1.0),
    ];
    for coof in [false, true] {
        for magnify in [false, true] {
            let props = Props {
                use_bar_magnifier: magnify,
                calc_on_order_fills: coof,
                ..Props::default()
            };
            let inputs: Vec<BarInput> = chart
                .iter()
                .enumerate()
                .map(|(i, bar)| BarInput {
                    intrabar: if i == 2 { lower.to_vec() } else { Vec::new() },
                    ..BarInput::from(*bar)
                })
                .collect();
            let ran = run(props, &inputs, |ctx| {
                if ctx.index() == 0 {
                    ctx.send(Command::Entry(EntryArgs::new("L", Direction::Long)));
                    ctx.send(Command::Exit(
                        ExitArgs::new("X", "L").limit(105.0).stop(95.0),
                    ));
                }
            });
            let exit = ran.broker.trades[0].exit_price;
            let expected = if magnify { 95.0 } else { 105.0 };
            assert_eq!(exit, expected, "coof={coof} magnify={magnify}");
        }
    }
    // A buy limit inside the gap between two lower bars fills at the open
    // after the gap, not at the limit.
    let chart = bars(&[(100.0, 100.0, 100.0, 100.0), (100.0, 101.0, 89.0, 90.0)]);
    let lower = [
        Bar::new(DAY, 100.0, 101.0, 99.0, 100.0, 1.0),
        Bar::new(DAY + DAY / 2, 90.0, 91.0, 89.0, 90.0, 1.0),
    ];
    for coof in [false, true] {
        let props = Props {
            use_bar_magnifier: true,
            calc_on_order_fills: coof,
            ..Props::default()
        };
        let inputs = vec![
            BarInput::from(chart[0]),
            BarInput {
                intrabar: lower.to_vec(),
                ..BarInput::from(chart[1])
            },
        ];
        let ran = run(props, &inputs, |ctx| {
            if ctx.index() == 0 {
                ctx.send(Command::Entry(
                    EntryArgs::new("L", Direction::Long).limit(95.0),
                ));
            }
        });
        assert_eq!(fills(&ran.broker), [(1, 90.0)], "coof={coof}");
    }
}

/// Given both `trail_price` and `trail_points`, the nearer level activates
/// the trailing stop.
#[test]
fn the_nearer_trailing_activation_wins() {
    let data = bars(&[
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 106.0, 100.0, 104.0),
    ]);
    let props = || Props {
        mintick: 1.0,
        ..Props::default()
    };
    let b = drive(&data, props(), |i, b| {
        if i == 0 {
            b.entry(&EntryArgs::new("L", Direction::Long));
            let mut exit = ExitArgs::new("T", "L").trail_points(5.0, 2.0);
            exit.trail_price = Some(110.0);
            b.exit(&exit);
        }
    });
    // Activated at 105 (5 ticks), best 106, stop 104 on the way to the close.
    assert_eq!(fills(&b), [(1, 100.0), (2, 104.0)]);
    // With only the 110 activation price, it never activates.
    let b = drive(&data, props(), |i, b| {
        if i == 0 {
            b.entry(&EntryArgs::new("L", Direction::Long));
            b.exit(&ExitArgs::new("T", "L").trail_price(110.0, 2.0));
        }
    });
    assert!(b.trades.is_empty());
}
