// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pine strategies end to end: one generic script per order type and rule,
//! run on hand-made bars, with the fills and the Strategy Report numbers
//! worked out by hand. They cover entries and reversals, `strategy.order`
//! netting, bracket and trailing exits, OCA groups, pyramiding, a margin
//! call, the risk rules, `process_orders_on_close`, `calc_on_order_fills`,
//! `calc_on_every_history_tick`, the bar magnifier, currency conversion,
//! every `strategy.*` variable and accessor, order-fill alerts and the
//! serializable report. The scripts hold order mechanics only, no trading
//! strategy.

use joseph_pine::backtest::{Fill, MARGIN_CALL};
use joseph_pine::strategy::StrategyReport;
use joseph_pine::{
    AlertKind, Bar, Env, Inputs, MemoryHost, Output, PineStudy, SymbolInfo, Timeframe, Unit,
    compile,
};
use std::sync::Arc;

/// 2024-01-01T00:00:00Z in UTC epoch milliseconds.
const T0: i64 = 1_704_067_200_000;

/// One day in milliseconds.
const DAY: i64 = 86_400_000;

/// One hour in milliseconds.
const HOUR: i64 = 3_600_000;

/// The daily interval.
const D1: Timeframe = Timeframe::new(1, Unit::Day);

/// Returns bars `step` apart from `T0` with the given (open, high, low,
/// close).
fn bars_every(step: i64, ohlc: &[(f64, f64, f64, f64)]) -> Vec<Bar> {
    ohlc.iter()
        .enumerate()
        .map(|(i, &(open, high, low, close))| Bar {
            time: T0 + i as i64 * step,
            open,
            high,
            low,
            close,
            volume: 1.0,
        })
        .collect()
}

/// Returns daily bars with the given (open, high, low, close).
fn days(ohlc: &[(f64, f64, f64, f64)]) -> Vec<Bar> {
    bars_every(DAY, ohlc)
}

/// A flat daily bar at 100.
const FLAT: (f64, f64, f64, f64) = (100.0, 100.0, 100.0, 100.0);

/// Compiles `source` in `env` and runs it on `bars` at `tf`; returns the
/// study and its output, failing on any error.
fn run_in(env: Env, source: &str, bars: &[Bar], tf: Timeframe) -> (PineStudy, Output) {
    let script = compile(source, "strategy.pine", env).unwrap_or_else(|e| panic!("{e}"));
    let mut study = script.study(&Inputs::default());
    let out = study.run(bars, tf);
    assert!(study.error().is_none(), "{:?}", study.error());
    (study, out)
}

/// Runs `source` on daily `bars` for the default symbol.
fn run(source: &str, bars: &[Bar]) -> (PineStudy, Output) {
    run_in(Env::default(), source, bars, D1)
}

/// Returns `(id, bar, price, signed qty)` of every fill.
fn fills(study: &PineStudy) -> Vec<(String, usize, f64, f64)> {
    study
        .broker()
        .expect("a strategy")
        .fills
        .iter()
        .map(|f: &Fill| (f.id.clone(), f.bar, f.price, f.qty))
        .collect()
}

/// Returns the report of `study` after `bars`.
fn report(study: &PineStudy, bars: &[Bar]) -> StrategyReport {
    study.report(bars, D1).expect("a strategy")
}

/// Returns the order-fill alert messages of `study`.
fn fill_alerts(study: &PineStudy) -> Vec<String> {
    study
        .alerts()
        .iter()
        .filter(|a| a.kind == AlertKind::OrderFill)
        .map(|a| a.message.clone())
        .collect()
}

/// Asserts that `a` and `b` agree to 1e-9.
#[track_caller]
fn close_to(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} vs {b}");
}

/// Entries at market fill at the next open; an entry against the
/// position reverses it in one order, and `strategy.close` closes it.
#[test]
fn entries_reverse_and_close() {
    let bars = days(&[
        (100.0, 101.0, 99.0, 100.0),
        (100.0, 106.0, 99.0, 105.0),
        (105.0, 111.0, 104.0, 110.0),
        (110.0, 111.0, 94.0, 95.0),
        (95.0, 96.0, 89.0, 90.0),
        (90.0, 91.0, 89.0, 90.0),
    ]);
    let (study, _) = run(
        r#"//@version=6
strategy("Entries", initial_capital = 10000, default_qty_value = 2)
if bar_index == 0
    strategy.entry("L", strategy.long)
if bar_index == 2
    strategy.entry("S", strategy.short)
if bar_index == 4
    strategy.close("S")
"#,
        &bars,
    );
    assert_eq!(
        fills(&study),
        [
            ("L".into(), 1, 100.0, 2.0),
            ("S".into(), 3, 110.0, -2.0),
            ("S".into(), 3, 110.0, -2.0),
            ("Close entry(s) order S".into(), 5, 90.0, 2.0),
        ]
    );
    let r = report(&study, &bars).report;
    assert_eq!(r.all.net_profit, 60.0);
    assert_eq!(r.all.total_trades, 2);
    assert_eq!(r.all.winners, 2);
    assert_eq!(r.all.percent_profitable, Some(100.0));
    assert_eq!(r.long.net_profit, 20.0);
    assert_eq!(r.short.net_profit, 40.0);
    assert_eq!(r.all.profit_factor, None);
    assert_eq!(r.trades.len(), 2);
    assert_eq!(r.equity.len(), bars.len());
    close_to(r.equity[5].equity, 10_060.0);
}

/// `strategy.order` nets against the position: a sell of 1 against a long
/// of 3 closes 1 and leaves 2.
#[test]
fn orders_net_against_the_position() {
    let bars = days(&[
        FLAT,
        FLAT,
        (100.0, 104.0, 100.0, 104.0),
        (104.0, 104.0, 104.0, 104.0),
    ]);
    let (study, out) = run(
        r#"//@version=6
strategy("Netting")
if bar_index == 0
    strategy.order("Buy", strategy.long, qty = 3)
if bar_index == 1
    strategy.order("Sell", strategy.short, qty = 1, limit = 103)
plot(strategy.position_size)
"#,
        &bars,
    );
    assert_eq!(
        fills(&study),
        [
            ("Buy".into(), 1, 100.0, 3.0),
            ("Sell".into(), 2, 103.0, -1.0)
        ]
    );
    assert_eq!(out.plots[0], [0.0, 3.0, 2.0, 2.0]);
    let b = study.broker().unwrap();
    assert_eq!(b.trades.len(), 1);
    assert_eq!(b.trades[0].pnl, 3.0);
}

/// A bracket exit fills its target or its stop, by ticks from the entry,
/// with the leg's comment.
#[test]
fn bracket_exits_fill_target_or_stop() {
    let bars = days(&[
        FLAT,
        (100.0, 103.0, 99.0, 102.0),
        (102.0, 106.0, 101.0, 105.0),
        (105.0, 105.0, 95.0, 96.0),
    ]);
    let source = r#"//@version=6
strategy("Bracket")
if bar_index == 0
    strategy.entry("L", strategy.long)
strategy.exit("X", "L", profit = 500, loss = 300, comment_profit = "TP", comment_loss = "SL")
"#;
    let (study, _) = run(source, &bars);
    assert_eq!(
        fills(&study),
        [("L".into(), 1, 100.0, 1.0), ("X".into(), 2, 105.0, -1.0)]
    );
    let trade = &study.broker().unwrap().trades[0];
    assert_eq!((trade.exit_comment.as_str(), trade.pnl), ("TP", 5.0));
    // The stop: price drops through 97 on bar 1.
    let bars = days(&[FLAT, (100.0, 101.0, 96.0, 98.0), FLAT]);
    let (study, _) = run(source, &bars);
    assert_eq!(
        fills(&study),
        [("L".into(), 1, 100.0, 1.0), ("X".into(), 1, 97.0, -1.0)]
    );
    assert_eq!(study.broker().unwrap().trades[0].exit_comment, "SL");
    let r = report(&study, &bars).report;
    assert_eq!(r.all.losers, 1);
    assert_eq!(r.all.largest_loss, Some(-3.0));
}

/// A trailing stop activates `trail_points` ticks into profit and then
/// follows the best price by `trail_offset` ticks.
#[test]
fn trailing_stops_follow_the_best_price() {
    let bars = days(&[
        FLAT,
        (100.0, 101.0, 99.5, 100.5),
        (100.5, 105.0, 100.4, 104.5),
        (104.5, 104.6, 101.0, 102.0),
    ]);
    let (study, _) = run(
        r#"//@version=6
strategy("Trailing")
if bar_index == 0
    strategy.entry("L", strategy.long)
strategy.exit("T", "L", trail_points = 200, trail_offset = 100, comment_trailing = "trail")
"#,
        &bars,
    );
    let f = fills(&study);
    assert_eq!(f.len(), 2, "{f:?}");
    // The stop follows bar 2's high, 105, by 1 and fills at 104 on bar 3.
    assert_eq!((f[1].1, f[1].2), (3, 104.0));
    assert_eq!(study.broker().unwrap().trades[0].exit_comment, "trail");
}

/// One-cancels-all: a fill cancels the rest of a `cancel` group and shrinks
/// the rest of a `reduce` group.
#[test]
fn oca_groups_cancel_or_reduce() {
    let bars = days(&[FLAT, (100.0, 100.0, 96.0, 99.0), (99.0, 99.0, 90.0, 95.0)]);
    let source = |kind: &str| {
        format!(
            r#"//@version=6
strategy("OCA", pyramiding = 2)
if bar_index == 0
    strategy.order("A", strategy.long, qty = 1, limit = 98, oca_name = "g", oca_type = strategy.oca.{kind})
    strategy.order("B", strategy.long, qty = 3, limit = 92, oca_name = "g", oca_type = strategy.oca.{kind})
"#
        )
    };
    let (study, _) = run(&source("cancel"), &bars);
    assert_eq!(fills(&study), [("A".into(), 1, 98.0, 1.0)]);
    assert!(study.broker().unwrap().pending.is_empty());
    let (study, _) = run(&source("reduce"), &bars);
    assert_eq!(
        fills(&study),
        [("A".into(), 1, 98.0, 1.0), ("B".into(), 2, 92.0, 2.0)]
    );
    let (study, _) = run(&source("none"), &bars);
    assert_eq!(
        fills(&study),
        [("A".into(), 1, 98.0, 1.0), ("B".into(), 2, 92.0, 3.0)]
    );
}

/// `pyramiding` caps same-direction entries; the entry turned away is used
/// up.
#[test]
fn pyramiding_caps_entries() {
    let bars = days(&[FLAT; 5]);
    let source = |n: u32| {
        format!(
            r#"//@version=6
strategy("Pyramiding", pyramiding = {n})
if bar_index < 3
    strategy.entry("E" + str.tostring(bar_index), strategy.long)
plot(strategy.opentrades)
"#
        )
    };
    let (_, out) = run(&source(2), &bars);
    assert_eq!(out.plots[0], [0.0, 1.0, 2.0, 2.0, 2.0]);
    let (study, out) = run(&source(1), &bars);
    assert_eq!(out.plots[0], [0.0, 1.0, 1.0, 1.0, 1.0]);
    assert!(study.broker().unwrap().pending.is_empty());
}

/// A long whose margin the equity can no longer cover is liquidated, and
/// `strategy.margin_liquidation_price` says where beforehand.
#[test]
fn margin_calls_liquidate() {
    let bars = days(&[
        FLAT,
        (100.0, 100.0, 90.0, 90.0),
        (90.0, 90.0, 60.0, 60.0),
        (60.0, 60.0, 60.0, 60.0),
    ]);
    let (study, out) = run(
        r#"//@version=6
strategy("Margin", initial_capital = 1000, margin_long = 50)
if bar_index == 0
    strategy.entry("L", strategy.long, qty = 15)
plot(strategy.margin_liquidation_price)
"#,
        &bars,
    );
    close_to(out.plots[0][1], 500.0 / 7.5);
    let b = study.broker().unwrap();
    assert_eq!(b.margin_calls.len(), 1);
    assert!(b.fills.iter().any(|f| f.id == MARGIN_CALL && f.bar == 2));
    let r = report(&study, &bars).report;
    assert_eq!(r.margin_calls, 1);
    assert!(r.liquidated_volume > 0.0);
}

/// `strategy.risk.allow_entry_in` turns an entry the other way into a
/// close; `max_intraday_filled_orders` halts the session's trading;
/// `max_position_size` trims entries.
#[test]
fn risk_rules_limit_trading() {
    let bars = days(&[FLAT; 5]);
    let (study, out) = run(
        r#"//@version=6
strategy("Allow long")
strategy.risk.allow_entry_in(strategy.direction.long)
if bar_index == 0
    strategy.entry("L", strategy.long)
if bar_index == 2
    strategy.entry("S", strategy.short)
plot(strategy.position_size)
"#,
        &bars,
    );
    assert_eq!(out.plots[0], [0.0, 1.0, 1.0, 0.0, 0.0]);
    assert_eq!(study.broker().unwrap().trades[0].exit_id, "S");
    // Daily bars: each bar is a session.
    let (study, _) = run(
        r#"//@version=6
strategy("One fill a day", pyramiding = 5)
strategy.risk.max_intraday_filled_orders(1)
strategy.risk.max_position_size(3)
if bar_index == 0
    strategy.entry("A", strategy.long, qty = 2)
    strategy.entry("B", strategy.long, qty = 2)
"#,
        &bars,
    );
    // Both market orders fill at the open, B trimmed to the size cap; the
    // fill count then halts the session and closes the position.
    assert_eq!(
        fills(&study),
        [
            ("A".into(), 1, 100.0, 2.0),
            ("B".into(), 1, 100.0, 1.0),
            ("Risk management".into(), 1, 100.0, -3.0),
        ]
    );
    assert_eq!(
        study.broker().unwrap().risk.halts,
        [joseph_pine::backtest::RiskHalt::MaxIntradayFilledOrders]
    );
}

/// `process_orders_on_close` fills market orders at the close of the bar
/// that places them.
#[test]
fn process_orders_on_close_fills_at_the_close() {
    let bars = days(&[
        (100.0, 101.0, 99.0, 100.5),
        (101.0, 103.0, 100.0, 102.0),
        FLAT,
    ]);
    let (study, out) = run(
        r#"//@version=6
strategy("On close", process_orders_on_close = true)
if bar_index == 0
    strategy.entry("L", strategy.long)
if bar_index == 1
    strategy.close("L")
plot(strategy.position_size)
"#,
        &bars,
    );
    assert_eq!(
        fills(&study),
        [
            ("L".into(), 0, 100.5, 1.0),
            ("Close entry(s) order L".into(), 1, 102.0, -1.0)
        ]
    );
    // The script sees each fill on the next bar.
    assert_eq!(out.plots[0], [0.0, 1.0, 0.0]);
    close_to(study.broker().unwrap().net_profit, 1.5);
}

/// `calc_on_order_fills` runs the script again after each fill, and a
/// `varip` counter sees every run while `var` sees one per bar.
#[test]
fn calc_on_order_fills_runs_after_each_fill() {
    let bars = days(&[
        FLAT,
        (100.0, 110.0, 90.0, 105.0),
        (105.0, 105.0, 105.0, 105.0),
    ]);
    let (study, out) = run(
        r#"//@version=6
strategy("Fills", calc_on_order_fills = true)
varip int runs = 0
var int bars = 0
runs += 1
bars += 1
if bar_index == 0
    strategy.entry("L", strategy.long)
if strategy.opentrades == 1
    strategy.exit("X", "L", limit = 108)
plot(runs)
plot(bars)
"#,
        &bars,
    );
    assert_eq!(
        fills(&study),
        [("L".into(), 1, 100.0, 1.0), ("X".into(), 1, 108.0, -1.0)]
    );
    // Bar 1: after the entry, after the exit, and the closing run.
    assert_eq!(out.plots[0], [1.0, 4.0, 5.0]);
    assert_eq!(out.plots[1], [1.0, 2.0, 3.0]);
}

/// `calc_on_every_history_tick` runs each historical bar on its open, its
/// extremes and its close; a market order sent on a tick fills on the
/// next one.
#[test]
fn history_ticks_run_each_bar_four_times() {
    let bars = days(&[
        FLAT,
        (100.0, 105.0, 98.0, 103.0),
        (103.0, 103.0, 103.0, 103.0),
    ]);
    let (study, out) = run(
        r#"//@version=6
strategy("Ticks", calc_on_every_history_tick = true)
varip int runs = 0
runs += 1
var int confirmed = 0
if barstate.isconfirmed
    confirmed += 1
if bar_index == 1 and close < open and strategy.opentrades == 0
    strategy.entry("L", strategy.long)
plot(runs)
plot(confirmed)
"#,
        &bars,
    );
    assert_eq!(out.plots[0], [4.0, 8.0, 12.0]);
    assert_eq!(out.plots[1], [1.0, 2.0, 3.0]);
    // Bar 1's path is 100, 98, 105, 103: the order sent at 98 fills at
    // the next tick, 105.
    assert_eq!(fills(&study), [("L".into(), 1, 105.0, 1.0)]);
}

/// The bar magnifier walks the host's lower-timeframe bars: the stop the
/// price reached first fills, where the standard path (high first on a
/// tie) gives the target.
#[test]
fn the_bar_magnifier_walks_lower_timeframe_bars() {
    let hourly = bars_every(HOUR, &[FLAT, (100.0, 110.0, 90.0, 100.0), FLAT]);
    let lower: Vec<Bar> = [
        (100.0, 100.0, 95.0, 95.0),
        (95.0, 95.0, 90.0, 90.0),
        (90.0, 95.0, 90.0, 95.0),
        (95.0, 105.0, 95.0, 105.0),
        (105.0, 110.0, 105.0, 110.0),
        (110.0, 110.0, 100.0, 100.0),
    ]
    .iter()
    .enumerate()
    .map(|(i, &(open, high, low, close))| Bar {
        time: T0 + HOUR + i as i64 * 600_000,
        open,
        high,
        low,
        close,
        volume: 1.0,
    })
    .collect();
    let host = Arc::new(MemoryHost::new());
    host.set_bars("DEMO:DEMO", Timeframe::new(10, Unit::Minute), lower);
    let source = |magnify: bool| {
        format!(
            r#"//@version=6
strategy("Magnifier", use_bar_magnifier = {magnify})
if bar_index == 0
    strategy.entry("L", strategy.long)
    strategy.exit("X", "L", limit = 108, stop = 92)
"#
        )
    };
    let env = || Env::default().with_host(host.clone());
    let h1 = Timeframe::new(1, Unit::Hour);
    let (standard, _) = run_in(env(), &source(false), &hourly, h1);
    assert_eq!(fills(&standard)[1], ("X".into(), 1, 108.0, -1.0));
    let (magnified, _) = run_in(env(), &source(true), &hourly, h1);
    assert_eq!(fills(&magnified)[1], ("X".into(), 1, 92.0, -1.0));
    assert!(magnified.wanted().is_empty());
}

/// An account currency other than the symbol's converts profits at the
/// host's rate; the conversion functions use it too.
#[test]
fn currency_conversion_uses_the_host_rate() {
    let bars = days(&[
        FLAT,
        FLAT,
        (110.0, 110.0, 110.0, 110.0),
        (110.0, 110.0, 110.0, 110.0),
    ]);
    let host = Arc::new(MemoryHost::new());
    host.set_currency_rates("USD", "EUR", vec![(0, 0.5)]);
    let source = r#"//@version=6
strategy("FX", currency = currency.EUR)
if bar_index == 0
    strategy.entry("L", strategy.long)
if bar_index == 2
    strategy.close("L")
plot(strategy.convert_to_account(10))
plot(strategy.convert_to_symbol(10))
plot(request.currency_rate("EUR", "USD"))
"#;
    let env = Env::new(SymbolInfo::default()).with_host(host);
    let (study, out) = run_in(env, source, &bars, D1);
    assert_eq!(study.broker().unwrap().net_profit, 5.0);
    assert_eq!(out.plots[0][3], 5.0);
    assert_eq!(out.plots[1][3], 20.0);
    assert_eq!(out.plots[2][3], 2.0);
    let r = report(&study, &bars).report;
    assert_eq!(r.all.net_profit, 5.0);
    assert_eq!(r.properties.props.currency.as_deref(), Some("EUR"));
    // Without a rate the strategy stops with an error that says so.
    let script = compile(source, "fx.pine", Env::default()).unwrap();
    let mut study = script.study(&Inputs::default());
    study.run(&bars, D1);
    let e = study.error().expect("no rate");
    assert!(e.message.contains("USD to EUR"), "{e}");
}

/// Every `strategy.*` variable and trade accessor, read on the last bar
/// of a hand-worked run: a long of 2 from 100 to 110, then a short of 1
/// from 109 still open at 105.
#[test]
fn variables_and_accessors_read_the_broker() {
    let bars = days(&[
        FLAT,
        (100.0, 102.0, 98.0, 101.0),
        (101.0, 111.0, 100.0, 110.0),
        (110.0, 110.0, 108.0, 109.0),
        (109.0, 112.0, 105.0, 106.0),
        (106.0, 107.0, 104.0, 105.0),
    ]);
    let (study, out) = run(
        r#"//@version=6
strategy("Variables", default_qty_value = 2)
if bar_index == 0
    strategy.entry("L", strategy.long, comment = "in")
if bar_index == 2
    strategy.close("L", comment = "out")
if bar_index == 3
    strategy.entry("S", strategy.short, qty = 1)
plot(strategy.netprofit)
plot(strategy.netprofit_percent)
plot(strategy.grossprofit)
plot(strategy.grossprofit_percent)
plot(strategy.grossloss)
plot(strategy.grossloss_percent)
plot(strategy.wintrades)
plot(strategy.losstrades)
plot(strategy.eventrades)
plot(strategy.closedtrades)
plot(strategy.opentrades)
plot(strategy.position_size)
plot(strategy.position_avg_price)
plot(strategy.openprofit)
plot(strategy.equity)
plot(strategy.initial_capital)
plot(strategy.avg_trade)
plot(strategy.avg_winning_trade)
plot(strategy.avg_losing_trade)
plot(strategy.max_contracts_held_all)
plot(strategy.max_contracts_held_long)
plot(strategy.max_contracts_held_short)
plot(strategy.opentrades.capital_held)
plot(strategy.default_entry_qty(50))
plot(strategy.closedtrades.entry_price(0))
plot(strategy.closedtrades.exit_price(0))
plot(strategy.closedtrades.entry_bar_index(0))
plot(strategy.closedtrades.exit_bar_index(0))
plot(strategy.closedtrades.profit(0))
plot(strategy.closedtrades.profit_percent(0))
plot(strategy.closedtrades.size(0))
plot(strategy.closedtrades.max_runup(0))
plot(strategy.closedtrades.max_runup_percent(0))
plot(strategy.closedtrades.max_drawdown(0))
plot(strategy.closedtrades.max_drawdown_percent(0))
plot(strategy.closedtrades.commission(0))
plot(strategy.opentrades.entry_price(0))
plot(strategy.opentrades.size(0))
plot(strategy.opentrades.profit(0))
plot(strategy.opentrades.entry_bar_index(0))
plot(strategy.opentrades.max_runup(0))
plot(strategy.opentrades.max_drawdown(0))
plot(strategy.closedtrades.first_index)
plot(strategy.closedtrades.entry_time(0) == time[4] ? 1 : 0)
plot(strategy.closedtrades.exit_time(0) == time[2] ? 1 : 0)
plot(strategy.opentrades.entry_time(0) == time[1] ? 1 : 0)
plot(strategy.margin_liquidation_price > 0 ? 1 : 0)
var string texts = ""
if barstate.islast
    texts := strategy.closedtrades.entry_id(0) + "|" + strategy.closedtrades.exit_id(0) + "|" + strategy.closedtrades.entry_comment(0) + "|" + strategy.closedtrades.exit_comment(0) + "|" + strategy.opentrades.entry_id(0) + "|" + strategy.opentrades.entry_comment(0) + "|" + strategy.position_entry_name + "|" + strategy.account_currency
    log.info(texts)
plot(strategy.opentrades.profit_percent(0))
plot(strategy.opentrades.commission(0))
plot(strategy.openprofit_percent)
plot(strategy.max_drawdown)
plot(strategy.max_runup)
plot(na(strategy.closedtrades.entry_price(5)) ? 1 : 0)
"#,
        &bars,
    );
    let last = |k: usize| *out.plots[k].last().unwrap();
    let expected = [
        20.0,        // netprofit
        0.002,       // netprofit_percent
        20.0,        // grossprofit
        0.002,       // grossprofit_percent
        0.0,         // grossloss
        0.0,         // grossloss_percent
        1.0,         // wintrades
        0.0,         // losstrades
        0.0,         // eventrades
        1.0,         // closedtrades
        1.0,         // opentrades
        -1.0,        // position_size
        109.0,       // position_avg_price
        4.0,         // openprofit
        1_000_024.0, // equity
        1_000_000.0, // initial_capital
        20.0,        // avg_trade
        20.0,        // avg_winning_trade
        f64::NAN,    // avg_losing_trade
        2.0,         // max_contracts_held_all
        2.0,         // max_contracts_held_long
        1.0,         // max_contracts_held_short
        105.0,       // opentrades.capital_held
        2.0,         // default_entry_qty
        100.0,       // closedtrades.entry_price
        110.0,       // closedtrades.exit_price
        1.0,         // closedtrades.entry_bar_index
        3.0,         // closedtrades.exit_bar_index
        20.0,        // closedtrades.profit
        10.0,        // closedtrades.profit_percent
        2.0,         // closedtrades.size
        22.0,        // closedtrades.max_runup
        11.0,        // closedtrades.max_runup_percent
        4.0,         // closedtrades.max_drawdown
        2.0,         // closedtrades.max_drawdown_percent
        0.0,         // closedtrades.commission
        109.0,       // opentrades.entry_price
        -1.0,        // opentrades.size
        4.0,         // opentrades.profit
        4.0,         // opentrades.entry_bar_index
        5.0,         // opentrades.max_runup
        3.0,         // opentrades.max_drawdown
        0.0,         // closedtrades.first_index
        1.0,         // closedtrades.entry_time
        1.0,         // closedtrades.exit_time
        1.0,         // opentrades.entry_time
        1.0,         // margin_liquidation_price
    ];
    for (k, want) in expected.iter().enumerate() {
        let got = last(k);
        assert!(
            (want.is_nan() && got.is_nan()) || (got - want).abs() < 1e-9,
            "plot {k}: {got} vs {want}"
        );
    }
    let n = expected.len();
    close_to(last(n), 4.0 / 109.0 * 100.0);
    assert_eq!(last(n + 1), 0.0);
    close_to(last(n + 2), 4.0 / 109.0 * 100.0);
    assert!(last(n + 3) >= 0.0 && last(n + 4) > 0.0);
    assert_eq!(last(n + 5), 1.0);
    assert_eq!(
        study.logs().last().unwrap().message,
        "L|Close entry(s) order L|in|out|S|S|S|USD"
    );
}

/// Order fills raise alerts from the `//@strategy_alert_message`
/// template, with each order's `alert_message` and TradingView's
/// placeholders; a reversal is one order; `disable_alert` silences one.
#[test]
fn order_fills_raise_alerts() {
    let bars = days(&[FLAT, FLAT, FLAT, FLAT, FLAT, FLAT]);
    let (study, _) = run(
        r#"//@version=6
//@strategy_alert_message {{strategy.order.action}} {{strategy.order.contracts}} {{strategy.order.id}} msg={{strategy.order.alert_message}} pos={{strategy.position_size}} {{strategy.prev_market_position}}>{{strategy.market_position}} size={{strategy.market_position_size}} was={{strategy.prev_market_position_size}} @ {{strategy.order.price}} on {{ticker}} c={{strategy.order.comment}}
strategy("Alerts")
if bar_index == 0
    strategy.entry("L", strategy.long, qty = 2, alert_message = "go long")
if bar_index == 1
    strategy.entry("S", strategy.short, qty = 1, alert_message = "go short", comment = "rev")
if bar_index == 2
    strategy.close_all(alert_message = "flat")
if bar_index == 3
    strategy.entry("Q", strategy.long, disable_alert = true)
"#,
        &bars,
    );
    assert_eq!(
        fill_alerts(&study),
        [
            "buy 2 L msg=go long pos=2 flat>long size=2 was=0 @ 100.00 on DEMO c=L",
            "sell 3 S msg=go short pos=-1 long>short size=1 was=2 @ 100.00 on DEMO c=rev",
            "buy 1 Close entry(s) order all msg=flat pos=0 short>flat size=0 was=1 @ 100.00 on DEMO c=",
        ]
    );
    let alert = study
        .alerts()
        .iter()
        .find(|a| a.kind == AlertKind::OrderFill)
        .unwrap();
    assert_eq!((alert.bar, alert.time, alert.forming), (1, T0 + DAY, false));
}

/// Without the annotation the message is TradingView's default; an exit's
/// leg raises its own alert message.
#[test]
fn exit_legs_raise_their_own_alerts() {
    let bars = days(&[FLAT, (100.0, 106.0, 100.0, 105.0), FLAT]);
    let (study, _) = run(
        r#"//@version=6
strategy("Exit alerts")
if bar_index == 0
    strategy.entry("L", strategy.long)
strategy.exit("X", "L", profit = 500, loss = 500, alert_profit = "took profit", alert_loss = "stopped")
"#,
        &bars,
    );
    assert_eq!(
        fill_alerts(&study),
        [
            "Order buy @ 1 filled on DEMO. New strategy position is 1",
            "Order sell @ 1 filled on DEMO. New strategy position is 0",
        ]
    );
    let (study, _) = run(
        r#"//@version=6
//@strategy_alert_message {{strategy.order.alert_message}}
strategy("Exit alerts")
strategy.risk.max_drawdown(1, strategy.cash, alert_message = "risk stop")
if bar_index == 0
    strategy.entry("L", strategy.long, alert_message = "in")
strategy.exit("X", "L", profit = 500, alert_profit = "took profit", alert_loss = "stopped")
"#,
        &bars,
    );
    assert_eq!(fill_alerts(&study), ["in", "took profit"]);
    // A drawdown rule's forced close carries the rule's message.
    let falling = days(&[FLAT, (100.0, 100.0, 95.0, 95.0), FLAT]);
    let (study, _) = run(
        r#"//@version=6
//@strategy_alert_message {{strategy.order.id}}: {{strategy.order.alert_message}}
strategy("Risk alerts")
strategy.risk.max_drawdown(1, strategy.cash, alert_message = "risk stop")
if bar_index == 0
    strategy.entry("L", strategy.long, alert_message = "in")
"#,
        &falling,
    );
    assert_eq!(fill_alerts(&study), ["L: in", "Risk management: risk stop"]);
}

/// The Strategy Report comes with the run's fills, waiting orders and
/// Properties, and round-trips through JSON.
#[test]
fn the_report_is_serializable() {
    let bars = days(&[
        FLAT,
        (100.0, 104.0, 99.0, 103.0),
        (103.0, 104.0, 96.0, 97.0),
        (97.0, 101.0, 96.0, 100.0),
    ]);
    let (study, _) = run(
        r#"//@version=6
strategy("Report", initial_capital = 1000)
length = input.int(3, "Length")
if bar_index == 0
    strategy.entry("L", strategy.long, qty = 2)
if bar_index == 2
    strategy.close("L")
    strategy.entry("L", strategy.long, qty = 1, limit = 90)
"#,
        &bars,
    );
    let r = report(&study, &bars);
    assert_eq!(r.fills.len(), 2);
    assert_eq!(r.pending.len(), 1);
    let rep = &r.report;
    assert_eq!(rep.all.net_profit, -6.0);
    assert_eq!(rep.all.net_profit_pct, -0.6);
    assert_eq!(rep.all.losers, 1);
    assert_eq!(rep.trades[0].entry_price, 100.0);
    assert_eq!(rep.trades[0].exit_price, 97.0);
    assert_eq!(rep.equity.len(), 4);
    assert_eq!(rep.properties.symbol.as_deref(), Some("DEMO:DEMO"));
    assert_eq!(rep.properties.timeframe.as_deref(), Some("1D"));
    assert_eq!(rep.properties.inputs[0].name, "Length");
    assert_eq!(rep.properties.inputs[0].value, "3");
    assert_eq!(rep.properties.props.initial_capital, 1000.0);
    close_to(rep.buy_hold_pnl, 0.0);
    let json = serde_json::to_string(&r).unwrap();
    let back: StrategyReport = serde_json::from_str(&json).unwrap();
    assert_eq!(back.report.all.net_profit, -6.0);
    assert_eq!(back.fills, r.fills);
}

/// On a live chart a strategy that calculates on the close fills its
/// orders on the forming bar's ticks without running, and each fill raises
/// one alert across the ticks and the bar's close.
#[test]
fn forming_bar_fills_alert_once() {
    let script = compile(
        r#"//@version=6
strategy("Live")
varip int runs = 0
runs += 1
if bar_index == 0
    strategy.entry("L", strategy.long)
plot(runs)
"#,
        "live.pine",
        Env::default(),
    )
    .unwrap();
    let mut instance = script.instance(&Inputs::default());
    let mut bars = days(&[FLAT, (100.0, 100.0, 100.0, 100.0)]);
    let mut raised = Vec::new();
    for close in [100.0, 101.0, 102.0] {
        bars[1].close = close;
        bars[1].high = close;
        instance.update(&bars, D1, true);
        raised.extend(
            instance
                .alerts()
                .iter()
                .filter(|a| a.kind == AlertKind::OrderFill && a.forming)
                .cloned(),
        );
        assert_eq!(instance.broker().unwrap().fills.len(), 1);
        // The script runs only on the close.
        assert!(instance.output().plots[0][1].is_nan());
    }
    assert_eq!(raised.len(), 1, "{raised:?}");
    instance.update(&bars, D1, false);
    let closed: Vec<_> = instance
        .alerts()
        .iter()
        .filter(|a| a.kind == AlertKind::OrderFill)
        .collect();
    assert!(closed.is_empty(), "{closed:?}");
    assert_eq!(instance.output().plots[0][1], 2.0);
    let report = instance.report(&bars, D1).unwrap();
    assert_eq!(report.report.trades.len(), 1);
}
