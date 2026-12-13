// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! OpenTern's broker tests, ported with their expected values unchanged.
//!
//! From OpenTern `crates/engine/src/broker.rs` (`mod tests`) at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. The margin-call example is
//! the Pine manual's (TSLA); the percent-of-equity sizing rule was matched
//! by OpenTern's maintainer to a TradingView report on BINANCE:BTCUSDT 1D.
//! Changes in the port: Joseph's field names, and `allow_entry_in` set
//! through the risk rules.

use joseph_backtest::{
    Bar, Broker, CommissionType, Direction, MARGIN_CALL, OcaType, Order, OrderKind, Props, QtyType,
};

/// Returns a bar at `t` with the given prices.
fn bar(t: i64, o: f64, h: f64, l: f64, c: f64) -> Bar {
    Bar::new(t, o, h, l, c, 1.0)
}

/// Runs `bars` through a broker with `props`; `orders(i, broker)` places
/// orders on bar `i`'s close.
fn run(bars: &[Bar], props: Props, mut orders: impl FnMut(usize, &mut Broker)) -> Broker {
    let mut broker = Broker::new(props);
    for (i, x) in bars.iter().enumerate() {
        broker.open_bar(i, x);
        orders(i, &mut broker);
        broker.close_bar(x);
    }
    broker
}

/// Returns an exit `id` from `from` with target `limit` and `stop`.
fn bracket(id: &str, from: &str, limit: Option<f64>, stop: Option<f64>) -> Order {
    let mut exit = Order::market(id, OrderKind::Exit, true);
    exit.from_entry = from.to_owned();
    exit.limit = limit;
    exit.stop = stop;
    exit
}

/// Checks that a market entry fills at the next open and a close at the
/// open after, with run-up and drawdown from the bars in between.
#[test]
fn market_entry_fills_next_open_and_close_fills_the_open_after() {
    let bars = [
        bar(0, 10.0, 11.0, 9.0, 10.0),
        bar(1, 12.0, 13.0, 11.0, 12.5),
        bar(2, 14.0, 15.0, 13.0, 14.0),
        bar(3, 15.0, 16.0, 14.0, 15.0),
    ];
    let b = run(&bars, Props::default(), |i, b| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
        }
        if i == 1 {
            b.submit(Order::market("L", OrderKind::Close, true));
        }
    });
    assert_eq!(b.trades.len(), 1);
    let t = &b.trades[0];
    assert_eq!(
        (t.entry_price, t.entry_bar, t.exit_price, t.exit_bar),
        (12.0, 1, 14.0, 2)
    );
    assert_eq!(t.pnl, 2.0);
    // Run-up: bar 1's high (13) and the exit at 14 → 2; worst low 11 → -1.
    // Bar 2's high came after the exit, so it doesn't count.
    assert_eq!((t.runup, t.drawdown), (2.0, -1.0));
    assert_eq!(b.position, vec![0.0, 1.0, 0.0, 0.0]);
    assert_eq!(b.equity[1], 1_000_000.0 + 0.5);
}

/// Checks that an entry the other way reverses the position.
#[test]
fn entry_in_the_other_direction_reverses() {
    let bars = [
        bar(0, 10.0, 10.0, 10.0, 10.0),
        bar(1, 10.0, 10.0, 10.0, 10.0),
        bar(2, 8.0, 8.0, 8.0, 8.0),
        bar(3, 8.0, 8.0, 8.0, 8.0),
    ];
    let b = run(&bars, Props::default(), |i, b| match i {
        0 => b.submit(Order::market("L", OrderKind::Entry, true)),
        1 => b.submit(Order::market("S", OrderKind::Entry, false)),
        _ => {}
    });
    assert_eq!(b.trades.len(), 1);
    assert_eq!(b.trades[0].pnl, -2.0);
    assert_eq!(b.position_size(), -1.0);
    assert_eq!(b.lots[0].price, 8.0);
    assert_eq!(b.fills[2].reversal_close, Some(1));
}

/// Checks that pyramiding 0 and 1 allow one entry and 2 allows two.
#[test]
fn pyramiding_limits_entries() {
    let bars: Vec<Bar> = (0..6).map(|i| bar(i, 10.0, 10.0, 10.0, 10.0)).collect();
    let entry = |_: usize, b: &mut Broker| b.submit(Order::market("L", OrderKind::Entry, true));
    let b = run(&bars, Props::default(), entry);
    assert_eq!(b.position_size(), 1.0, "pyramiding 0 allows one entry");
    let props = Props {
        pyramiding: 2,
        ..Props::default()
    };
    let b = run(&bars, props, entry);
    assert_eq!(b.position_size(), 2.0, "pyramiding 2 allows two entries");
}

/// Checks that a bracket fills whichever level the intrabar path meets
/// first, and that a gap through the stop fills at the open.
#[test]
fn exit_bracket_fills_stop_or_limit_along_the_intrabar_path() {
    // Entry at 100; target 110, stop 95. Bar 2's open is nearer its high,
    // so the path is O→H→L: the high (111) hits the target first.
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 101.0, 99.0, 100.0),
        bar(2, 108.0, 111.0, 90.0, 92.0),
    ];
    let orders = |i: usize, b: &mut Broker| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
            b.submit(bracket("X", "L", Some(110.0), Some(95.0)));
        }
    };
    let b = run(&bars, Props::default(), orders);
    assert_eq!(b.trades.len(), 1);
    assert_eq!(b.trades[0].exit_price, 110.0);
    // Same bar but opening near the low: O→L→H, so the stop goes first.
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 101.0, 99.0, 100.0),
        bar(2, 92.0, 111.0, 90.0, 92.0),
    ];
    let b = run(&bars, Props::default(), orders);
    // It gapped below the stop: filled at the open.
    assert_eq!(b.trades[0].exit_price, 92.0);
}

/// Checks tick-based targets with percent commission and slippage.
#[test]
fn tick_based_exits_commission_and_slippage() {
    let props = Props {
        mintick: 0.5,
        slippage: 2,
        commission_type: CommissionType::Percent,
        commission_value: 0.1,
        ..Props::default()
    };
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 100.0, 100.0, 100.0),
        bar(2, 100.0, 106.0, 100.0, 105.0),
    ];
    let b = run(&bars, props, |i, b| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
            let mut x = Order::market("TP", OrderKind::Exit, true);
            x.profit_ticks = Some(8.0);
            b.submit(x);
        }
    });
    let t = &b.trades[0];
    // Market entry with 2 ticks of slippage: 101; target 8 ticks above.
    assert_eq!(t.entry_price, 101.0);
    assert_eq!(t.exit_price, 105.0);
    let comm = 101.0 * 0.001 + 105.0 * 0.001;
    assert!((t.commission - comm).abs() < 1e-12);
    assert!((t.pnl - (4.0 - comm)).abs() < 1e-12);
}

/// Checks percent-of-equity sizing and fills at the signal bar's close.
#[test]
fn percent_of_equity_and_process_on_close() {
    let props = Props {
        initial_capital: 1000.0,
        qty_type: QtyType::PercentOfEquity,
        qty_value: 50.0,
        process_orders_on_close: true,
        ..Props::default()
    };
    let bars = [
        bar(0, 10.0, 10.0, 10.0, 10.0),
        bar(1, 20.0, 20.0, 20.0, 20.0),
    ];
    let b = run(&bars, props, |i, b| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
        }
    });
    // Filled at bar 0's close: 50% of 1000 at 10 = 50 contracts.
    assert_eq!(b.lots[0].qty, 50.0);
    assert_eq!(b.lots[0].bar, 0);
    assert_eq!(b.equity[1], 1000.0 + 50.0 * 10.0);
}

/// Checks that a trailing stop activates in profit, then trails.
#[test]
fn trailing_stop_activates_then_trails() {
    let props = Props {
        mintick: 1.0,
        ..Props::default()
    };
    // Entry at 100; activates 5 ticks up (105), trails by 3.
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 101.0, 99.0, 100.0),
        bar(2, 101.0, 110.0, 101.0, 109.0),
        bar(3, 109.0, 112.0, 108.0, 111.0),
        bar(4, 111.0, 111.0, 104.0, 105.0),
    ];
    let b = run(&bars, props, |i, b| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
            let mut x = Order::market("T", OrderKind::Exit, true);
            x.trail_points = Some(5.0);
            x.trail_offset = Some(3.0);
            x.comment_trailing = "trail".into();
            b.submit(x);
        }
    });
    assert_eq!(b.trades.len(), 1);
    // Best price 112 on bar 3 → stop 109; bar 4 falls through it.
    let t = &b.trades[0];
    assert_eq!((t.exit_price, t.exit_bar), (109.0, 4));
    assert_eq!(t.exit_comment, "trail");
}

/// Checks a short trailing stop activates in profit and trails above the
/// lowest price, TradingView's mirror of the long.
#[test]
fn short_trailing_stop_trails_above_the_lowest_price() {
    let props = Props {
        mintick: 1.0,
        ..Props::default()
    };
    // Short entry at 100; activates 5 ticks down (95), trails by 3: the
    // stop sits 3 above the lowest price since (87 on bar 3 → stop 90,
    // which the rise to 91.5 crosses).
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 101.0, 99.0, 100.0),
        bar(2, 99.0, 99.0, 90.0, 91.0),
        bar(3, 91.0, 92.0, 87.0, 91.5),
    ];
    let b = run(&bars, props, |i, b| {
        if i == 0 {
            b.submit(Order::market("S", OrderKind::Entry, false));
            let mut x = Order::market("T", OrderKind::Exit, true);
            x.trail_points = Some(5.0);
            x.trail_offset = Some(3.0);
            x.comment_trailing = "trail".into();
            b.submit(x);
        }
    });
    assert_eq!(b.trades.len(), 1);
    let t = &b.trades[0];
    assert_eq!((t.exit_price, t.exit_bar), (90.0, 3));
    assert_eq!(t.exit_comment, "trail");
}

/// Checks a trailing stop given both trail_price and trail_points
/// activates at the nearer level, as TradingView documents.
#[test]
fn trailing_stop_activates_at_the_nearer_level() {
    let props = Props {
        mintick: 1.0,
        ..Props::default()
    };
    // The price level 105 is nearer than the 110 points level, so 105
    // activates: best 106, the stop 2 below, bar 2 falls through it.
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 106.0, 100.0, 105.0),
        bar(2, 105.0, 105.0, 103.0, 104.0),
    ];
    let b = run(&bars, props.clone(), |i, b| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
            let mut x = Order::market("T", OrderKind::Exit, true);
            x.trail_price = Some(105.0);
            x.trail_points = Some(10.0);
            x.trail_offset = Some(2.0);
            b.submit(x);
        }
    });
    assert_eq!((b.trades[0].exit_price, b.trades[0].exit_bar), (104.0, 2));
    // The points level 103 is nearer than the 110 price level, so 103
    // activates: best 104, the stop 2 below, bar 2 falls through it.
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 104.0, 100.0, 103.0),
        bar(2, 103.0, 103.0, 99.0, 100.0),
    ];
    let b = run(&bars, props, |i, b| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
            let mut x = Order::market("T", OrderKind::Exit, true);
            x.trail_price = Some(110.0);
            x.trail_points = Some(3.0);
            x.trail_offset = Some(2.0);
            b.submit(x);
        }
    });
    assert_eq!((b.trades[0].exit_price, b.trades[0].exit_bar), (102.0, 2));
}

/// Checks cash sizing buys qty_value of the symbol at the fill price;
/// TradingView publishes no commission interaction for it, so no
/// commission is netted out.
#[test]
fn cash_sizing_buys_the_cash_value_at_the_price() {
    let props = Props {
        qty_type: QtyType::Cash,
        qty_value: 1_000.0,
        process_orders_on_close: true,
        ..Props::default()
    };
    let bars = [bar(0, 100.0, 100.0, 100.0, 100.0)];
    let b = run(&bars, props, |_, b| {
        b.submit(Order::market("L", OrderKind::Entry, true))
    });
    // 1,000 of cash at a price of 100 buys 10.
    assert_eq!(b.lots[0].qty, 10.0);
}

/// Checks percent-of-equity sizing leaves room for a cash commission:
/// TradingView publishes no formula for these, so the equity share
/// covers the position value plus the whole commission.
#[test]
fn percent_of_equity_sizing_accounts_for_cash_commissions() {
    let bars = [bar(0, 100.0, 100.0, 100.0, 100.0)];
    // Per contract: 1,000 of equity share at a price of 100 plus 5 per
    // contract buys 1,000 / 105.
    let props = Props {
        initial_capital: 10_000.0,
        qty_type: QtyType::PercentOfEquity,
        qty_value: 10.0,
        commission_type: CommissionType::CashPerContract,
        commission_value: 5.0,
        process_orders_on_close: true,
        ..Props::default()
    };
    let b = run(&bars, props.clone(), |_, b| {
        b.submit(Order::market("L", OrderKind::Entry, true))
    });
    assert!((b.lots[0].qty - 1_000.0 / 105.0).abs() < 1e-12);
    // Per order: the flat 5 comes off the cash, leaving 995 of position.
    let props = Props {
        commission_type: CommissionType::CashPerOrder,
        ..props
    };
    let b = run(&bars, props, |_, b| {
        b.submit(Order::market("L", OrderKind::Entry, true))
    });
    assert_eq!(b.lots[0].qty, 9.95);
}

/// Checks that two 50% exits close the whole entered size.
#[test]
fn two_half_exits_close_the_whole_position() {
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 100.0, 100.0, 100.0),
        bar(2, 100.0, 106.0, 100.0, 105.0),
        bar(3, 105.0, 112.0, 105.0, 111.0),
    ];
    let props = Props {
        qty_value: 10.0,
        ..Props::default()
    };
    let b = run(&bars, props, |i, b| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
            for (id, limit) in [("TP1", 105.0), ("TP2", 110.0)] {
                let mut x = bracket(id, "L", Some(limit), None);
                x.qty_percent = 50.0;
                b.submit(x);
            }
        }
    });
    assert_eq!(b.trades.len(), 2);
    assert_eq!((b.trades[0].qty, b.trades[0].exit_price), (5.0, 105.0));
    assert_eq!((b.trades[1].qty, b.trades[1].exit_price), (5.0, 110.0));
    assert_eq!(b.position_size(), 0.0);
}

/// Checks OCA cancel between two stop entries, and `allow_entry_in`.
#[test]
fn oca_cancel_and_allow_entry_in() {
    // Two stop entries in one OCA group: the first to trigger cancels the
    // other.
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 106.0, 99.0, 105.0),
        bar(2, 105.0, 105.0, 80.0, 81.0),
    ];
    let b = run(&bars, Props::default(), |i, b| {
        if i == 0 {
            for (id, long, stop) in [("Up", true, 105.0), ("Down", false, 90.0)] {
                let order = Order::market(id, OrderKind::Entry, long)
                    .with_stop(stop)
                    .with_oca("break", OcaType::Cancel);
                b.submit(order);
            }
        }
    });
    assert_eq!(b.position_size(), 1.0);
    assert!(b.pending.is_empty());
    // Longs only: a short entry just closes the long.
    let bars: Vec<Bar> = (0..4).map(|i| bar(i, 10.0, 10.0, 10.0, 10.0)).collect();
    let b = run(&bars, Props::default(), |i, b| match i {
        0 => {
            b.risk.rules.allow_entry_in = Some(Direction::Long);
            b.submit(Order::market("L", OrderKind::Entry, true));
        }
        1 => b.submit(Order::market("S", OrderKind::Entry, false)),
        _ => {}
    });
    assert_eq!(b.position_size(), 0.0);
    assert_eq!(b.trades.len(), 1);
}

/// Checks the Pine manual's margin-call example: TSLA daily, 300% of
/// equity, 25% margin.
#[test]
fn tradingviews_margin_call_example() {
    // The order is sized at the signal bar's close (4.396), rounded down to
    // whole shares, and fills at the next open (4.43).
    let props = Props {
        qty_type: QtyType::PercentOfEquity,
        qty_value: 300.0,
        margin_long: 25.0,
        min_qty: 1.0,
        mintick: 0.001,
        ..Props::default()
    };
    let bars = [
        bar(0, 4.3, 4.4, 4.3, 4.396),
        bar(1, 4.43, 4.5, 4.40, 4.45),
        bar(2, 4.2, 4.25, 3.9, 4.0),
    ];
    let b = run(&bars, props, |i, b| {
        if i == 0 {
            b.submit(Order::market("Long", OrderKind::Entry, true));
        }
    });
    assert_eq!(b.fills[0].qty, 682_438.0);
    assert_eq!(b.fills[0].price, 4.43);
    // At 3.9: available funds −27,069.19 → cover 27,763 shares, × 4.
    assert_eq!(b.margin_calls, vec![111_052.0]);
    let t = &b.trades[0];
    assert_eq!((t.qty, t.exit_price, t.exit_bar), (111_052.0, 3.9, 2));
    assert_eq!(t.exit_id, MARGIN_CALL);
    assert_eq!(b.position_size(), 682_438.0 - 111_052.0);
}

/// Checks that an entry whose margin the account can't pay is used up
/// unfilled, and that v5's zero margin never checks.
#[test]
fn an_entry_the_account_cant_pay_for_isnt_opened() {
    // 100% of equity sized at a close of 10 is 100 shares; the next bar
    // opens at 10.5, so they'd cost 1,050 of a 1,000 account.
    let bars = [
        bar(0, 10.0, 10.0, 10.0, 10.0),
        bar(1, 10.5, 10.5, 10.5, 10.5),
        bar(2, 10.5, 10.5, 10.5, 10.5),
    ];
    let props = Props {
        initial_capital: 1000.0,
        qty_type: QtyType::PercentOfEquity,
        qty_value: 100.0,
        min_qty: 1.0,
        ..Props::default()
    };
    let entry = |i: usize, b: &mut Broker| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
        }
    };
    let b = run(&bars, props.clone(), entry);
    assert_eq!(b.position_size(), 0.0);
    assert!(b.pending.is_empty(), "the order is used up");
    // Pine v5's default margin (0) never checks.
    let v5 = Props {
        margin_long: 0.0,
        margin_short: 0.0,
        ..props
    };
    let b = run(&bars, v5, entry);
    assert_eq!(b.position_size(), 100.0);
}

/// Checks that a losing full-size short is margin-called.
#[test]
fn a_losing_short_at_full_size_is_margin_called() {
    // Short 100 at 10 with 1,000 and 100% margin: at 11 equity is 900 and
    // the margin 1,100, so funds are −200 → cover 18 → 72 bought back.
    let bars = [
        bar(0, 10.0, 10.0, 10.0, 10.0),
        bar(1, 10.0, 10.0, 10.0, 10.0),
        bar(2, 10.0, 11.0, 10.0, 11.0),
    ];
    let props = Props {
        initial_capital: 1000.0,
        qty_type: QtyType::PercentOfEquity,
        qty_value: 100.0,
        min_qty: 1.0,
        ..Props::default()
    };
    let b = run(&bars, props, |i, b| {
        if i == 0 {
            b.submit(Order::market("S", OrderKind::Entry, false));
        }
    });
    assert_eq!(b.margin_calls, vec![72.0]);
    assert_eq!(b.position_size(), -28.0);
}

/// Checks that v6 takes the nearer of `limit` and `profit`, v5 `limit`.
#[test]
fn v6_exit_uses_the_level_reached_first() {
    let bars = [
        bar(0, 100.0, 100.0, 100.0, 100.0),
        bar(1, 100.0, 100.0, 100.0, 100.0),
        bar(2, 100.0, 112.0, 100.0, 111.0),
    ];
    let exit = |i: usize, b: &mut Broker| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
            let mut x = bracket("X", "", Some(110.0), None);
            x.profit_ticks = Some(5.0);
            b.submit(x);
        }
    };
    let v6 = Props {
        mintick: 1.0,
        ..Props::default()
    };
    assert_eq!(run(&bars, v6.clone(), exit).trades[0].exit_price, 105.0);
    let v5 = Props {
        nearest_exit: false,
        ..v6
    };
    assert_eq!(run(&bars, v5, exit).trades[0].exit_price, 110.0);
}

/// Checks that percent-of-equity sizing leaves room for the commission and
/// rounds down to the lot step.
#[test]
fn percent_of_equity_leaves_room_for_the_commission() {
    // 100% of 10,000 at a close of 100 with 0.1% commission: the position
    // plus its commission is the equity, rounded down to the lot step
    // (BTCUSDT's 0.00001, as TradingView does).
    let props = Props {
        initial_capital: 10_000.0,
        qty_type: QtyType::PercentOfEquity,
        qty_value: 100.0,
        commission_value: 0.1,
        min_qty: 0.00001,
        process_orders_on_close: true,
        ..Props::default()
    };
    let bars = [bar(0, 100.0, 100.0, 100.0, 100.0)];
    let b = run(&bars, props, |_, b| {
        b.submit(Order::market("L", OrderKind::Entry, true))
    });
    assert_eq!(b.lots[0].qty, 99.90009);
}

/// Checks that a serialized broker reads back equal.
#[test]
fn broker_round_trips_through_json() {
    let bars = [
        bar(0, 10.0, 11.0, 9.0, 10.0),
        bar(1, 12.0, 13.0, 11.0, 12.5),
    ];
    let b = run(&bars, Props::default(), |i, b| {
        if i == 0 {
            b.submit(Order::market("L", OrderKind::Entry, true));
            b.submit(bracket("X", "L", Some(20.0), Some(5.0)));
        }
    });
    let json = serde_json::to_string(&b).unwrap();
    assert_eq!(serde_json::from_str::<Broker>(&json).unwrap(), b);
}
