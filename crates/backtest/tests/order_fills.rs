// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! OpenTern's order-fill tests for `calc_on_order_fills`, ported to the
//! broker.
//!
//! From OpenTern `crates/pine/tests/order_fills.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`, where each test is a Pine
//! script. Here each script is the same logic as a Rust closure over
//! [`joseph_backtest::run`], and its `varip` counters are captured
//! variables; the expected fills, prices and execution counts are
//! OpenTern's, unchanged. Two tests are left to the Pine engine because
//! they test its state rollback, not the broker:
//! `rollback_keeps_varip_and_broker_and_commits_history_once` and
//! `forming_bar_recomputation_does_not_duplicate_committed_results`.

use joseph_backtest::{
    Bar, BarInput, CloseArgs, Command, CommissionType, Ctx, Direction, EntryArgs, ExitArgs,
    MARGIN_CALL, OcaType, Props, RiskRule, Stage, run,
};

/// Returns OpenTern's three test bars: flat at 100, a bar from 100 up to
/// 110, down to 80 and closing at 105, then flat at 105.
fn bars() -> Vec<BarInput> {
    [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 110.0, 80.0, 105.0),
        (105.0, 105.0, 105.0, 105.0),
    ]
    .into_iter()
    .map(|(o, h, l, c)| BarInput::from(Bar::new(0, o, h, l, c, 1.0)))
    .collect()
}

/// Returns default properties with `calc_on_order_fills` on.
fn coof() -> Props {
    Props {
        calc_on_order_fills: true,
        ..Props::default()
    }
}

/// Returns a market entry `id` going long.
fn long(id: &str) -> Command {
    Command::Entry(EntryArgs::new(id, Direction::Long))
}

/// Returns a market entry `id` going short.
fn short(id: &str) -> Command {
    Command::Entry(EntryArgs::new(id, Direction::Short))
}

/// Returns `(id, bar, price)` of every fill.
fn fills(broker: &joseph_backtest::Broker) -> Vec<(&str, usize, f64)> {
    broker
        .fills
        .iter()
        .map(|f| (f.id.as_str(), f.bar, f.price))
        .collect()
}

/// Counts executions like a `varip int passes` and returns its value at
/// each bar's close.
#[derive(Default)]
struct Passes {
    /// Executions so far.
    count: u32,
    /// The count at each bar's closing execution.
    at_close: Vec<f64>,
}

impl Passes {
    /// Counts the execution in `ctx`.
    fn tick(&mut self, ctx: &Ctx<'_>) {
        self.count += 1;
        if ctx.stage() == Stage::Close {
            self.at_close.push(f64::from(self.count));
        }
    }
}

/// A market fill arms an exit that fills later on the same bar.
#[test]
fn market_fill_arms_same_bar_exit() {
    let ran = run(coof(), &bars(), |ctx| {
        if ctx.index() == 0 {
            ctx.send(long("L1"));
        }
        if ctx.broker().lots.len() == 1 {
            ctx.send(Command::Exit(ExitArgs::new("TP", "L1").limit(108.0)));
        }
    });
    assert_eq!(
        ran.broker.trades.len(),
        1,
        "the market fill must arm TP before price reaches 108"
    );
}

/// Without `calc_on_order_fills` the script runs once per bar.
#[test]
fn omitted_and_disabled_coof_keep_one_execution_per_bar() {
    let mut sizes = Vec::new();
    let mut executions = 0;
    let ran = run(Props::default(), &bars(), |ctx| {
        executions += 1;
        if ctx.index() == 0 {
            ctx.send(long("L1"));
        }
        if ctx.broker().lots.len() == 1 {
            ctx.send(Command::Exit(ExitArgs::new("TP", "L1").limit(108.0)));
        }
        sizes.push(ctx.broker().position_size());
    });
    assert_eq!(sizes, [0.0, 1.0, 1.0]);
    assert_eq!(executions, 3);
    let b = &ran.broker;
    assert_eq!(b.fills.len(), 1);
    assert_eq!(b.trades.len(), 0);
    assert_eq!(b.equity, [1_000_000.0, 1_000_005.0, 1_000_005.0]);
}

/// Fill callbacks see the new trades and only the rest of the path.
#[test]
fn limit_and_exit_callbacks_see_trades_and_only_the_remaining_path() {
    for (any, closed_entry) in [(false, "L1"), (true, "L2")] {
        let props = Props {
            pyramiding: 2,
            close_entries_rule: if any {
                joseph_backtest::CloseEntriesRule::Any
            } else {
                joseph_backtest::CloseEntriesRule::Fifo
            },
            ..coof()
        };
        let ran = run(props, &bars(), |ctx| {
            let b = ctx.broker();
            let (open, closed) = (b.lots.len(), b.trades.len());
            let second_is_l2 = b.lots.get(1).is_some_and(|lot| lot.id == "L2");
            let tp_closed = b.trades.first().is_some_and(|t| t.exit_id == "TP");
            if ctx.index() == 0 {
                ctx.send(short("L1"));
            }
            if open == 1 && closed == 0 {
                ctx.send(Command::Entry(
                    EntryArgs::new("L2", Direction::Short).limit(106.0),
                ));
            }
            if open == 2 && second_is_l2 {
                ctx.send(Command::Exit(ExitArgs::new("TP", "L2").limit(95.0)));
            }
            if closed == 1 && tp_closed {
                ctx.send(Command::Entry(
                    EntryArgs::new("passed-high", Direction::Short).limit(108.0),
                ));
            }
        });
        let b = &ran.broker;
        assert_eq!(
            fills(b),
            [("L1", 1, 100.0), ("L2", 1, 106.0), ("TP", 1, 95.0)]
        );
        assert_eq!(b.trades.len(), 1);
        assert_eq!(b.trades[0].entry_id, closed_entry);
        assert_eq!(b.equity.len(), 3);
        assert_eq!(b.equity[1], 1_000_006.0);
        assert_eq!(b.position, [0.0, -1.0, -1.0]);
        assert_eq!(b.pending[0].id, "passed-high");
    }
}

/// Orders at one tick fill together before the script can react.
#[test]
fn same_tick_orders_fill_before_one_callback() {
    for (on_close, bar, expected) in [(false, 1, [1.0, 3.0, 4.0]), (true, 0, [1.0, 2.0, 3.0])] {
        let props = Props {
            process_orders_on_close: on_close,
            pyramiding: 2,
            ..coof()
        };
        let mut passes = Passes::default();
        let mut cancelled = false;
        let ran = run(props, &bars(), |ctx| {
            passes.tick(ctx);
            let open = ctx.broker().lots.len();
            let first_is_a = ctx.broker().lots.first().is_some_and(|lot| lot.id == "A");
            if ctx.index() == 0 && open == 0 {
                ctx.send(long("A"));
                ctx.send(long("B"));
            }
            if open == 1 && first_is_a {
                cancelled = true;
                ctx.send(Command::Cancel { id: "B".to_owned() });
            }
        });
        let b = &ran.broker;
        assert_eq!(fills(b), [("A", bar, 100.0), ("B", bar, 100.0)]);
        assert!(b.pending.is_empty());
        assert_eq!(passes.at_close, expected);
        assert!(!cancelled);
    }
}

/// Fills at different prices on one path segment get separate callbacks.
#[test]
fn different_prices_on_one_path_segment_have_separate_callbacks() {
    let props = Props {
        pyramiding: 2,
        ..coof()
    };
    let mut passes = Passes::default();
    let mut saw_one = Vec::new();
    let mut seen = false;
    let ran = run(props, &bars(), |ctx| {
        passes.tick(ctx);
        if ctx.index() == 0 {
            ctx.send(Command::Entry(
                EntryArgs::new("A", Direction::Long).limit(95.0),
            ));
            ctx.send(Command::Entry(
                EntryArgs::new("B", Direction::Long).limit(90.0),
            ));
        }
        if ctx.broker().lots.len() == 1 {
            seen = true;
        }
        if ctx.stage() == Stage::Close {
            saw_one.push(seen);
        }
    });
    assert_eq!(fills(&ran.broker), [("A", 1, 95.0), ("B", 1, 90.0)]);
    assert_eq!(passes.at_close, [1.0, 4.0, 5.0]);
    assert_eq!(saw_one, [false, true, true]);
}

/// Orders sent from the fills at the open get the open tick.
#[test]
fn orders_created_or_replaced_after_the_opening_fills_get_the_open_tick() {
    let props = Props {
        pyramiding: 4,
        ..coof()
    };
    let mut passes = Passes::default();
    let mut submitted = false;
    let ran = run(props, &bars(), |ctx| {
        passes.tick(ctx);
        if ctx.index() == 0 {
            ctx.send(long("A"));
            ctx.send(long("B"));
            ctx.send(Command::Entry(
                EntryArgs::new("replaced", Direction::Long).limit(70.0),
            ));
        }
        if ctx.broker().lots.len() == 2 && !submitted {
            submitted = true;
            ctx.send(Command::Entry(
                EntryArgs::new("replaced", Direction::Long).stop(100.0),
            ));
            ctx.send(long("new"));
        }
    });
    assert_eq!(
        fills(&ran.broker),
        [
            ("A", 1, 100.0),
            ("B", 1, 100.0),
            ("new", 1, 100.0),
            ("replaced", 1, 100.0)
        ]
    );
    assert_eq!(passes.at_close, [1.0, 4.0, 5.0]);
}

/// Returns `strategy.order` `id` buying `qty` at limit `limit` in OCA group
/// "g" of `kind`.
fn oca_order(id: &str, qty: f64, limit: f64, kind: OcaType) -> Command {
    Command::Order(
        EntryArgs::new(id, Direction::Long)
            .qty(qty)
            .limit(limit)
            .oca("g", kind),
    )
}

/// OCA cancel and reduce apply between orders filling at one tick.
#[test]
fn oca_cancel_and_reduce_apply_within_one_tick_group() {
    for (kind, expected) in [
        (OcaType::Cancel, vec![("A", 1.0)]),
        (OcaType::Reduce, vec![("A", 1.0), ("B", 2.0)]),
    ] {
        let mut passes = Passes::default();
        let ran = run(coof(), &bars(), |ctx| {
            passes.tick(ctx);
            if ctx.index() == 0 {
                ctx.send(oca_order("A", 1.0, 95.0, kind));
                ctx.send(oca_order("B", 3.0, 95.0, kind));
            }
        });
        let b = &ran.broker;
        let got: Vec<_> = b.fills.iter().map(|f| (f.id.as_str(), f.qty)).collect();
        assert_eq!(got, expected);
        assert!(b.fills.iter().all(|f| f.bar == 1 && f.price == 95.0));
        assert!(b.pending.is_empty());
        assert_eq!(passes.at_close, [1.0, 3.0, 4.0]);
    }
}

/// OCA cancel and reduce apply before the group's next fill.
#[test]
fn oca_cancel_and_reduce_apply_before_the_next_fill() {
    for (kind, expected) in [
        (OcaType::Cancel, vec![1.0]),
        (OcaType::Reduce, vec![1.0, 2.0]),
    ] {
        let ran = run(coof(), &bars(), |ctx| {
            if ctx.index() == 0 {
                ctx.send(oca_order("second", 3.0, 90.0, kind));
                ctx.send(oca_order("first", 1.0, 95.0, kind));
            }
        });
        let b = &ran.broker;
        assert_eq!(b.fills[0].id, "first");
        assert_eq!(b.fills.iter().map(|f| f.qty).collect::<Vec<_>>(), expected);
        assert!(b.pending.is_empty());
    }
}

/// An entry pyramiding turns away is used up without an extra callback.
#[test]
fn pyramiding_rejects_entry_without_an_extra_callback() {
    let props = Props {
        pyramiding: 1,
        ..coof()
    };
    let mut passes = Passes::default();
    let ran = run(props, &bars(), |ctx| {
        passes.tick(ctx);
        if ctx.index() == 0 {
            ctx.send(long("A"));
            ctx.send(long("B"));
        }
    });
    assert_eq!(ran.broker.fills.len(), 1);
    assert_eq!(passes.at_close, [1.0, 3.0, 4.0]);
}

/// Fill callbacks keep commission and slippage, and equity is recorded
/// once per bar.
#[test]
fn fills_keep_commission_and_slippage_and_commit_equity_once() {
    let props = Props {
        commission_type: CommissionType::CashPerOrder,
        commission_value: 2.0,
        slippage: 3,
        ..coof()
    };
    let ran = run(props, &bars(), |ctx| {
        if ctx.index() == 0 {
            ctx.send(long("A"));
        }
        if ctx.broker().lots.len() == 1 {
            ctx.send(Command::Exit(ExitArgs::new("TP", "A").limit(108.0)));
        }
    });
    let b = &ran.broker;
    assert_eq!(b.fills.len(), 2);
    assert_eq!(b.trades.len(), 1);
    assert_eq!(b.fills[0].price, 100.03);
    assert_eq!(b.fills[1].price, 108.0);
    assert_eq!(b.commission_paid, 4.0);
    assert_eq!(b.trades[0].commission, 4.0);
    assert!((b.net_profit - 3.97).abs() < 1e-9);
    assert_eq!(b.equity, [1_000_000.0, 1_000_003.97, 1_000_003.97]);
    assert_eq!(b.equity_hi.len(), 3);
    assert_eq!(b.equity_lo.len(), 3);
}

/// A margin call's liquidation runs the script like any fill.
#[test]
fn margin_liquidation_is_visible_to_its_callback() {
    let mut data = bars();
    data[1].bar.high = 150.0;
    let props = Props {
        initial_capital: 1000.0,
        margin_short: 100.0,
        ..coof()
    };
    let mut seen = false;
    let ran = run(props, &data, |ctx| {
        if ctx.index() == 0 {
            ctx.send(Command::Entry(
                EntryArgs::new("A", Direction::Short).qty(10.0),
            ));
        }
        let b = ctx.broker();
        if b.trades.len() == 1 && !seen && b.trades[0].exit_id == MARGIN_CALL {
            seen = true;
            ctx.send(Command::Entry(
                EntryArgs::new("after liquidation", Direction::Long).qty(1.0),
            ));
        }
    });
    let b = &ran.broker;
    assert_eq!(b.margin_calls, [10.0]);
    assert_eq!(b.fills[1].id, MARGIN_CALL);
    assert_eq!(b.net_profit, -500.0);
    // The position can open at the next tick, the close after the high.
    assert_eq!(b.fills[2].id, "after liquidation");
    assert_eq!(b.fills[2].bar, 1);
    assert_eq!(b.fills[2].price, 105.0);
}

/// Fills at the close don't run the bar again; the script sees them on
/// the next bar.
#[test]
fn process_orders_on_close_fills_dont_run_the_bar_again() {
    let props = Props {
        process_orders_on_close: true,
        ..coof()
    };
    let (mut open, mut closed) = (Vec::new(), Vec::new());
    let ran = run(props, &bars(), |ctx| {
        let b = ctx.broker();
        let (o, c) = (b.lots.len(), b.trades.len());
        if ctx.index() == 0 && o == 0 {
            ctx.send(long("A"));
        }
        if ctx.index() == 1 && o == 1 {
            ctx.send(Command::Close(CloseArgs::new("A")));
        }
        if ctx.stage() == Stage::Close {
            open.push(o);
            closed.push(c);
        }
    });
    let b = &ran.broker;
    assert_eq!(b.fills.len(), 2);
    assert_eq!((b.fills[0].bar, b.fills[0].price), (0, 100.0));
    assert_eq!((b.fills[1].bar, b.fills[1].price), (1, 105.0));
    // The script first sees each fill on the next bar (TradingView,
    // closing_tick oracle with process_orders_on_close).
    assert_eq!(open, [0, 1, 0]);
    assert_eq!(closed, [0, 0, 1]);
    assert_eq!(b.equity.len(), 3);
}

/// An exit that fills on the closing tick still allows the closing
/// calculation, whose market entry waits for the next bar.
#[test]
fn exit_fill_on_closing_tick_still_allows_a_closing_execution() {
    // The path visits 110 before L1 fills at 80, so 105 is first reachable
    // by the newly armed TP on the closing tick.
    let mut data = bars();
    data[2].bar.open = 102.0;
    data[2].bar.low = 102.0;
    let mut last = data[2].clone();
    last.bar.open = 103.0;
    last.bar.low = 103.0;
    data.push(last);
    let mut passes = Passes::default();
    let (mut saw_tp, mut submitted) = (false, false);
    let ran = run(coof(), &data, |ctx| {
        passes.tick(ctx);
        let b = ctx.broker();
        let (open, closed, flat) = (b.lots.len(), b.trades.len(), b.position_size() == 0.0);
        if ctx.index() == 0 {
            ctx.send(Command::Entry(
                EntryArgs::new("L1", Direction::Long).limit(80.0),
            ));
        }
        if open == 1 && closed == 0 {
            ctx.send(Command::Exit(ExitArgs::new("TP", "L1").limit(105.0)));
        }
        let tp_callback = closed == 1 && !saw_tp;
        if tp_callback {
            saw_tp = true;
        }
        if saw_tp && !tp_callback && !submitted && flat {
            submitted = true;
            ctx.send(long("L1"));
        }
    });
    let b = &ran.broker;
    let got: Vec<_> = b
        .fills
        .iter()
        .map(|f| (f.id.as_str(), f.exit, f.bar, f.price))
        .collect();
    assert_eq!(
        got,
        [
            ("L1", false, 1, 80.0),
            ("TP", true, 1, 105.0),
            ("L1", false, 2, 102.0)
        ]
    );
    assert_eq!(passes.at_close, [1.0, 4.0, 6.0, 7.0]);
    assert_eq!(b.equity.len(), data.len());
}

/// A market order sent from a fill that was not at the open waits for a
/// later tick.
#[test]
fn market_created_by_fill_waits_for_a_later_tick() {
    // A fills at the open before the open tick, so B (sent from A's fill)
    // fills on the open tick (TradingView, closing_tick oracle); C, sent
    // from B's fill, waits for the next tick.
    let props = Props {
        pyramiding: 3,
        ..coof()
    };
    let ran = run(props, &bars(), |ctx| {
        let open = ctx.broker().lots.len();
        if ctx.index() == 0 {
            ctx.send(long("A"));
        }
        if open == 1 {
            ctx.send(long("B"));
        }
        if open == 2 {
            ctx.send(long("C"));
        }
    });
    assert_eq!(
        fills(&ran.broker),
        [("A", 1, 100.0), ("B", 1, 100.0), ("C", 1, 110.0)]
    );
}

/// `immediately` closes at the fill's tick without filling other market
/// orders on close.
#[test]
fn immediately_closes_at_the_fill_tick_without_enabling_process_on_close() {
    let mut passes = Passes::default();
    let ran = run(coof(), &bars(), |ctx| {
        passes.tick(ctx);
        if ctx.index() == 0 {
            ctx.send(Command::Entry(
                EntryArgs::new("A", Direction::Long).limit(95.0),
            ));
        }
        if ctx.broker().lots.len() == 1 {
            ctx.send(Command::Close(CloseArgs {
                immediately: true,
                ..CloseArgs::new("A")
            }));
        }
    });
    let b = &ran.broker;
    assert_eq!(b.fills.len(), 2);
    assert_eq!((b.fills[0].bar, b.fills[0].price), (1, 95.0));
    assert_eq!((b.fills[1].bar, b.fills[1].price), (1, 95.0));
    assert_eq!(b.trades.len(), 1);
    assert_eq!(passes.at_close, [1.0, 4.0, 5.0]);
}

/// A buy limit fills at its price, without slippage.
#[test]
fn a_buy_limit_does_not_take_adverse_slippage() {
    let props = Props {
        slippage: 3,
        ..coof()
    };
    let ran = run(props, &bars(), |ctx| {
        if ctx.index() == 0 {
            ctx.send(Command::Entry(
                EntryArgs::new("A", Direction::Long).limit(95.0),
            ));
        }
    });
    assert_eq!(ran.broker.fills.len(), 1);
    assert_eq!(ran.broker.fills[0].price, 95.0);
}

/// A stop-limit placed again stays armed, and both its limit and the
/// exit's need price to go past them.
#[test]
fn stop_limit_stays_armed_and_both_limits_require_verification() {
    let mut data = bars();
    data[1].bar = Bar::new(0, 105.0, 110.0, 94.99, 102.0, 1.0);
    data[2].bar = Bar::new(0, 102.0, 104.0, 94.90, 99.01, 1.0);
    data.push(BarInput::from(Bar::new(0, 99.0, 100.0, 98.0, 100.0, 1.0)));
    let props = Props {
        fill_limits_assumption: 5,
        ..coof()
    };
    let ran = run(props, &data, |ctx| {
        let b = ctx.broker();
        let (size, closed) = (b.position_size(), b.trades.len());
        if size == 0.0 && closed == 0 {
            ctx.send(Command::Entry(
                EntryArgs::new("L", Direction::Long).limit(95.0).stop(108.0),
            ));
        }
        if size > 0.0 {
            ctx.send(Command::Exit(ExitArgs::new("TP", "L").limit(99.0)));
        }
    });
    assert_eq!(fills(&ran.broker), [("L", 2, 95.0), ("TP", 3, 99.0)]);
}

/// Two verified limits at one tick both fill at the limit price.
#[test]
fn verified_limits_at_one_tick_keep_the_limit_price() {
    let props = Props {
        fill_limits_assumption: 5,
        ..coof()
    };
    let mut passes = Passes::default();
    let ran = run(props, &bars(), |ctx| {
        passes.tick(ctx);
        if ctx.index() == 0 {
            for id in ["A", "B"] {
                ctx.send(Command::Order(
                    EntryArgs::new(id, Direction::Long).limit(95.0),
                ));
            }
        }
    });
    let prices: Vec<f64> = ran.broker.fills.iter().map(|f| f.price).collect();
    assert_eq!(prices, [95.0, 95.0]);
    assert_eq!(passes.at_close, [1.0, 3.0, 4.0]);
}

/// The fill-count rule can halt a reversal between its two legs.
#[test]
fn fill_limit_can_halt_a_reversal_before_its_opening_leg() {
    let ran = run(coof(), &bars()[..2], |ctx| {
        ctx.send(Command::Risk(RiskRule::MaxIntradayFilledOrders {
            count: 2,
        }));
        if ctx.index() == 0 {
            ctx.send(long("A"));
        }
        if ctx.broker().position_size() > 0.0 {
            ctx.send(short("R"));
        }
    });
    let b = &ran.broker;
    let got: Vec<_> = b.fills.iter().map(|f| (f.id.as_str(), f.exit)).collect();
    assert_eq!(got, [("A", false), ("R", true)]);
    assert!(b.halted());
    assert!(b.pending.is_empty());
    assert!(b.lots.is_empty());
}

/// A reversal's two legs are one group: the script never sees it flat.
#[test]
fn reversal_reports_each_fill_once() {
    let mut saw_flat = false;
    let ran = run(coof(), &bars(), |ctx| {
        let b = ctx.broker();
        let (size, closed) = (b.position_size(), b.trades.len());
        if ctx.index() == 0 {
            ctx.send(long("A"));
        }
        if size > 0.0 {
            ctx.send(short("R"));
        }
        if closed == 1 && size == 0.0 {
            saw_flat = true;
        }
    });
    let b = &ran.broker;
    let got: Vec<_> = b
        .fills
        .iter()
        .map(|f| (f.id.as_str(), f.exit, f.price))
        .collect();
    assert_eq!(
        got,
        [("A", false, 100.0), ("R", true, 100.0), ("R", false, 100.0)]
    );
    // TradingView never shows a flat position between the two legs
    // (shared_tick oracle, reversal mode: +1, then -1).
    assert!(!saw_flat);
    assert_eq!(b.trades.len(), 1);
    assert_eq!(b.position, [0.0, -1.0, -1.0]);
}
