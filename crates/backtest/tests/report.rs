// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Strategy Report metrics against values worked by hand: a short trade
//! with percent commission, reversed into a long that is still open.

use joseph_backtest::{
    Bar, BarInput, BenchmarkContext, Command, Direction, EntryArgs, InputValue, Props, Report,
    ReportContext, Streaks, time::utc_minutes, trades_csv,
};

/// Milliseconds in a day.
const DAY: i64 = 86_400_000;

/// Asserts that `actual` is within 1e-9 of `expected`.
#[track_caller]
fn near(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "{actual} is not {expected}"
    );
}

/// Asserts that `actual` holds a value within 1e-9 of `expected`.
#[track_caller]
fn near_some(actual: Option<f64>, expected: f64) {
    near(actual.expect("a value"), expected);
}

/// Returns the run's bars: bar 1 dips to 48 and rises to 52, bar 2 opens
/// at 45 (where the reversal fills) and bar 3 closes at 46.
fn bars() -> Vec<Bar> {
    [
        (50.0, 50.0, 50.0, 50.0),
        (50.0, 52.0, 48.0, 49.0),
        (45.0, 46.0, 44.0, 44.0),
        (44.0, 46.0, 43.0, 46.0),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (o, h, l, c))| Bar::new(i as i64 * DAY, o, h, l, c, 1.0))
    .collect()
}

/// Returns the report of: short 10 at bar 1's open (50), reversed long 10
/// at bar 2's open (45), 0.1% commission, 10,000 of capital.
fn report() -> Report {
    let props = Props {
        initial_capital: 10_000.0,
        commission_value: 0.1,
        ..Props::default()
    };
    let inputs: Vec<BarInput> = bars().into_iter().map(Into::into).collect();
    let ran = joseph_backtest::run(props, &inputs, |ctx| match ctx.index() {
        0 => ctx.send(Command::Entry(
            EntryArgs::new("S", Direction::Short).qty(10.0),
        )),
        1 => ctx.send(Command::Entry(
            EntryArgs::new("L", Direction::Long).qty(10.0),
        )),
        _ => {}
    });
    let context = ReportContext {
        symbol: Some("TEST".to_owned()),
        timeframe: Some("1D".to_owned()),
        inputs: vec![InputValue {
            name: "Length".to_owned(),
            value: "14".to_owned(),
        }],
        benchmark: None,
    };
    Report::with_context(&ran.broker, &bars(), &context)
}

/// Checks the benchmark analytics of a run that names a benchmark.
#[test]
fn a_named_benchmark_compares_against_its_symbol() {
    let props = Props {
        initial_capital: 10_000.0,
        commission_value: 0.1,
        ..Props::default()
    };
    let inputs: Vec<BarInput> = bars().into_iter().map(Into::into).collect();
    let ran = joseph_backtest::run(props, &inputs, |ctx| match ctx.index() {
        0 => ctx.send(Command::Entry(
            EntryArgs::new("S", Direction::Short).qty(10.0),
        )),
        1 => ctx.send(Command::Entry(
            EntryArgs::new("L", Direction::Long).qty(10.0),
        )),
        _ => {}
    });
    // The benchmark tracks the run's equity exactly — its closes are the
    // equity curve itself — so beta is 1, alpha 0 and the return
    // difference never varies.
    let context = ReportContext {
        symbol: Some("TEST".to_owned()),
        timeframe: Some("1D".to_owned()),
        inputs: vec![],
        benchmark: Some(BenchmarkContext {
            instrument: "BENCH".to_owned(),
            closes: vec![10_000.0, 10_010.0, 10_039.05, 10_059.05],
        }),
    };
    let r = Report::with_context(&ran.broker, &bars(), &context);
    let bench = r.benchmark.expect("a benchmark");
    assert_eq!(bench.instrument, "BENCH");
    assert_eq!(bench.equity.len(), 4);
    near(bench.equity[0].equity, 10_000.0);
    near(bench.equity[3].equity, 10_059.05);
    near_some(bench.beta, 1.0);
    assert!(bench.alpha.expect("alpha").abs() < 1e-9);
    assert_eq!(bench.information_ratio, None);
}

/// Checks the Performance and Trades analysis figures.
#[test]
fn performance_and_trades_analysis() {
    let r = report();
    // Short 50 → 45 on 10: gross 50; commission 0.5 in, 0.45 out.
    near(r.all.net_profit, 49.05);
    near(r.all.net_profit_pct, 0.4905);
    near(r.all.gross_profit, 49.05);
    near(r.all.gross_loss, 0.0);
    assert_eq!(r.all.profit_factor, None);
    near(r.all.commission, 0.95);
    assert_eq!((r.all.total_trades, r.all.winners, r.all.losers), (1, 1, 0));
    near_some(r.all.percent_profitable, 100.0);
    // Profit % of the 500 put in.
    near_some(r.all.avg_trade_pct, 9.81);
    near_some(r.all.largest_win_pct, 9.81);
    near_some(r.all.largest_win_pct_of_gross, 100.0);
    assert_eq!(r.all.largest_loss, None);
    near_some(r.all.avg_bars, 1.0);
    assert_eq!(r.short.total_trades, 1);
    assert_eq!(r.long.total_trades, 0);
    // The open long: (46 − 45) × 10 − 0.45 entry commission.
    near(r.all.open_pnl, 9.55);
    near(r.long.open_pnl, 9.55);
    near(r.short.open_pnl, 0.0);
    assert_eq!((r.all.open_trades, r.long.open_trades), (1, 1));
    near(r.open_pnl_pct, 0.0955);
    assert_eq!(r.all.max_contracts, 10.0);
    // Buy and hold: 50 → 46 on 10,000.
    near(r.buy_hold_pnl, -800.0);
    near(r.buy_hold_pct, -8.0);
    near(r.outperformance, 849.05);
}

/// Checks the Risk/performance ratios and run-ups and drawdowns.
#[test]
fn ratios_runups_and_drawdowns() {
    let r = report();
    // Close equity: 10,000; 10,010 (short marked at 49); 10,039.05 (closed
    // +49.05, long marked at 44); 10,059.05 (long marked at 46).
    let equity: Vec<f64> = r.equity.iter().map(|p| p.equity).collect();
    assert_eq!(equity.len(), 4);
    near(equity[1], 10_010.0);
    near(equity[2], 10_039.05);
    near(equity[3], 10_059.05);
    near(r.max_drawdown, 0.0);
    near(r.max_runup, 59.05);
    assert_eq!(r.return_of_max_drawdown, None);
    // Headline drawdown: the short's worst point (52) cost 20 plus its
    // 0.5 entry commission from the 10,000 peak; the long's (43) 20.45
    // from 10,049.05.
    near(r.max_drawdown_intrabar, 20.5);
    near(r.max_drawdown_intrabar_pct, 0.205);
    // Headline run-up: the long's best (46) is 10 − 0.45 above 10,049.05,
    // 58.6 above the 10,000 trough.
    near(r.max_runup_intrabar, 58.6);
    near(r.max_runup_intrabar_pct, 0.586);
    // Margin 100% of 10 × close on bars 1, 2 and 3: 490, 440, 460.
    near(r.max_margin_used, 490.0);
    near(r.avg_margin_used, (490.0 + 440.0 + 460.0) / 3.0);
    near_some(r.margin_efficiency, 49.05 / 490.0 * 100.0);
    near(r.account_size_required, 20.5 + 490.0);
    near_some(r.return_on_account_size, 49.05 / 510.5 * 100.0);
    assert_eq!(r.net_profit_pct_of_largest_loss, None);
    // Three days: CAGR compounds the 0.5905% return over 365 / 3.
    near_some(
        r.cagr,
        ((10_059.05f64 / 10_000.0).powf(365.0 / 3.0) - 1.0) * 100.0,
    );
    // Everything is in one month: no monthly returns.
    assert_eq!((r.sharpe, r.sortino), (None, None));
    assert_eq!(r.margin_calls, 0);
    let last = &r.equity[3];
    near(last.buy_hold_equity, 10_000.0 * 46.0 / 50.0);
    assert_eq!(last.position, 10.0);
}

/// Checks the buy-and-hold benchmark is based on the price the first
/// position opened at, not the first bar's open (TradingView's basis).
#[test]
fn buy_and_hold_is_based_on_the_first_position() {
    let props = Props {
        initial_capital: 10_000.0,
        ..Props::default()
    };
    let inputs: Vec<BarInput> = bars().into_iter().map(Into::into).collect();
    // Enter at bar 1: the fill is bar 2's open (45), not bar 0's open (50).
    let ran = joseph_backtest::run(props, &inputs, |ctx| {
        if ctx.index() == 1 {
            ctx.send(Command::Entry(
                EntryArgs::new("L", Direction::Long).qty(10.0),
            ));
        }
    });
    let r = Report::new(&ran.broker, &bars());
    // The whole capital from 45 to the last close of 46.
    near(r.buy_hold_pct, (46.0 / 45.0 - 1.0) * 100.0);
    near(r.buy_hold_pnl, 10_000.0 * (46.0 / 45.0 - 1.0));
    near(r.outperformance, r.all.net_profit - r.buy_hold_pnl);
    // The benchmark line is anchored at the same price.
    near(r.equity[0].buy_hold_equity, 10_000.0 * 50.0 / 45.0);
}

/// Checks the account size required is TradingView's sum of the max
/// intrabar drawdown and the max margin used, with no cap at capital.
#[test]
fn account_size_required_is_not_capped_at_capital() {
    // One contract entered at 100 with 50% margin: the close of 295 ties
    // up 147.5 of margin against capital of 100, and the price never went
    // against the position, so the account size is the 147.5 of margin.
    let props = Props {
        initial_capital: 100.0,
        margin_long: 50.0,
        ..Props::default()
    };
    let bs = [
        Bar::new(0, 100.0, 100.0, 100.0, 100.0, 1.0),
        Bar::new(DAY, 100.0, 300.0, 100.0, 295.0, 1.0),
    ];
    let inputs: Vec<BarInput> = bs.iter().copied().map(Into::into).collect();
    let ran = joseph_backtest::run(props, &inputs, |ctx| {
        if ctx.index() == 0 {
            ctx.send(Command::Entry(
                EntryArgs::new("L", Direction::Long).qty(1.0),
            ));
        }
    });
    let r = Report::new(&ran.broker, &bs);
    near(r.max_drawdown_intrabar, 0.0);
    near(r.max_margin_used, 147.5);
    near(r.account_size_required, 147.5);
}

/// Checks the streaks, time patterns, per-signal breakdown, run-up and
/// drawdown periods, the drawdown stats, the capital-efficiency detail
/// and the gross equity curve of the hand-worked run.
#[test]
fn streaks_periods_and_gross_equity() {
    let r = report();
    // One closed winner (+49.05) and an open long: one win, no losses.
    assert_eq!(
        (
            r.streaks.longest_win_count,
            r.streaks.longest_win_amount,
            r.streaks.longest_loss_count,
            r.streaks.current
        ),
        (1, 49.05, 0, 1)
    );
    // The closed short opened 1970-01-02 00:00 UTC: hour 0, Friday (5),
    // January (1), one bar long.
    let hour = &r.time_patterns.hour;
    assert_eq!(hour.len(), 1);
    assert_eq!((hour[0].key, hour[0].trades, hour[0].winners), (0, 1, 1));
    near_some(hour[0].win_rate, 100.0);
    near(hour[0].net_profit, 49.05);
    near_some(hour[0].avg_bars, 1.0);
    assert_eq!(r.time_patterns.weekday[0].key, 5);
    assert_eq!(r.time_patterns.month[0].key, 1);
    // The entry carried no comment, so the signal is the order id "S".
    assert_eq!(r.signals.len(), 1);
    assert_eq!(r.signals[0].signal, "S");
    near(r.signals[0].net_profit, 49.05);
    near(r.signals[0].gross_profit, 49.05);
    near(r.signals[0].gross_loss, 0.0);
    // The close equity rises the whole way: one run-up period.
    assert_eq!(r.periods.len(), 1);
    let up = &r.periods[0];
    assert!(up.up);
    assert_eq!((up.start_bar, up.end_bar, up.bars), (0, 3, 3));
    assert_eq!(up.start_time_ms, 0);
    assert_eq!(up.end_time_ms, 3 * DAY);
    near(up.amount, 59.05);
    near(up.amount_pct, 0.5905);
    // No drawdowns, and the run ends at its high.
    assert_eq!(r.drawdown_periods, 0);
    assert_eq!(r.longest_drawdown_bars, None);
    near(r.current_drawdown, 0.0);
    near(r.current_drawdown_pct, 0.0);
    assert_eq!(r.current_drawdown_bars, 0);
    // The short was in the market at bar 1's close only (it reversed at
    // bar 2's open): margin 10 × 49. Net per unit of average margin.
    near_some(r.avg_margin_per_trade, 490.0);
    near_some(
        r.avg_profit_per_unit_margin,
        49.05 / ((490.0 + 440.0 + 460.0) / 3.0),
    );
    // The short's 0.95 commission enters equity at bar 2; the gross curve
    // adds it back from there (the open long's entry commission is not
    // in equity yet, so it is not added back).
    let gross: Vec<f64> = r.equity.iter().map(|p| p.gross_equity).collect();
    assert_eq!(gross.len(), 4);
    near(gross[0], 10_000.0);
    near(gross[1], 10_010.0);
    near(gross[2], 10_040.0);
    near(gross[3], 10_060.0);
}

/// Checks the List of trades, its CSV and the Properties tab.
#[test]
fn list_of_trades_and_properties() {
    let r = report();
    let rows = &r.trades;
    assert_eq!(rows.len(), 2);
    let short = &rows[0];
    assert_eq!((short.number, short.long, short.open), (1, false, false));
    near(short.runup, 50.0);
    near(short.drawdown, -20.0);
    near(short.runup_pct, 10.0);
    near(short.drawdown_pct, -4.0);
    let long = &rows[1];
    assert_eq!((long.number, long.long, long.open), (2, true, true));
    assert_eq!(long.exit_time_ms, None);
    near(long.profit, 9.55);
    near(long.cum_profit, 58.6);
    near(long.exit_price, 46.0);
    let csv = trades_csv(rows, utc_minutes);
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(
        lines[1],
        "1,Entry short,S,1970-01-02 00:00,50,10,49.05,9.81,49.05,0.49,50.00,10.00,-20.00,-4.00"
    );
    assert_eq!(
        lines[2],
        "1,Exit short,L,1970-01-03 00:00,45,10,49.05,9.81,49.05,0.49,50.00,10.00,-20.00,-4.00"
    );
    assert!(lines[3].starts_with("2,Entry long,L,1970-01-03 00:00,45,10,9.55,"));
    assert!(lines[4].starts_with("2,Open long,,,46,10,9.55,"));
    let p = &r.properties;
    assert_eq!(
        (p.symbol.as_deref(), p.timeframe.as_deref()),
        (Some("TEST"), Some("1D"))
    );
    assert_eq!(p.bars, 4);
    assert_eq!(
        (p.first_bar_time_ms, p.last_bar_time_ms),
        (Some(0), Some(3 * DAY))
    );
    assert_eq!(
        (p.first_trade_time_ms, p.last_trade_time_ms),
        (Some(DAY), Some(2 * DAY))
    );
    assert_eq!(p.inputs[0].value, "14");
    assert_eq!(p.props.commission_value, 0.1);
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<Report>(&json).unwrap(), r);
}

/// Checks the report of a run without bars or trades.
#[test]
fn an_empty_run_reports_nothing_undefined() {
    let broker = joseph_backtest::Broker::default();
    let r = Report::new(&broker, &[]);
    assert_eq!(r.all.total_trades, 0);
    assert_eq!(r.all.avg_trade, None);
    assert_eq!(r.sharpe, None);
    assert!(r.equity.is_empty());
    assert_eq!(r.account_size_required, 0.0);
    assert_eq!(r.return_on_account_size, None);
    // Nothing is defined without a run: empty breakdowns and zero stats.
    assert!(r.periods.is_empty());
    assert_eq!(r.streaks, Streaks::default());
    assert!(r.time_patterns.hour.is_empty());
    assert!(r.signals.is_empty());
    assert_eq!(r.monte_carlo, None);
    assert_eq!(r.rolling, None);
    assert_eq!(r.seasonality, None);
    assert_eq!(r.outcomes, None);
    assert_eq!(r.benchmark, None);
    assert_eq!(r.drawdown_periods, 0);
    assert_eq!(r.longest_drawdown_bars, None);
    near(r.current_drawdown, 0.0);
    assert_eq!(r.current_drawdown_bars, 0);
    assert_eq!(r.avg_margin_per_trade, None);
    assert_eq!(r.avg_profit_per_unit_margin, None);
}
