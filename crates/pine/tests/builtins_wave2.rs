// SPDX-License-Identifier: MIT
//! Wave 2 built-ins: `chart.*` and `runtime.calculation.mode` from the
//! host, currency rates and conversion, `sort_field`, `time()`'s bar
//! offsets, the remaining `syminfo.*`, the regular-session bars, ticker ids
//! with modifiers and non-standard chart types, the declaration's
//! arguments, `display.pine_screener`, `alert()` frequencies, Java-style
//! `str.match` and the pivot tie rule. Every fixture is a generic,
//! built-in-style study.

mod common;

use common::{DAY, HOUR, T0, compile_with, from_closes, h1};
use joseph_pine::study::{Display, Scale};
use joseph_pine::{
    Bar, CalculationMode, ChartInfo, ChartType, Env, Inputs, MemoryHost, SessionCalendar,
    SessionKind, SymbolDetails, SymbolInfo, TickerId, Timeframe, Unit,
};
use std::sync::Arc;

/// Compiles `src` against `env`, runs it on `bars` hourly and returns its
/// plots, panicking on a runtime error.
fn plots(src: &str, env: Env, bars: &[Bar]) -> Vec<Vec<f64>> {
    let script = compile_with(src, env);
    let mut study = script.study(&Inputs::default());
    let out = study.run(bars, h1());
    if let Some(e) = study.error() {
        panic!("runtime error: {e}\n--- script ---\n{src}");
    }
    out.plots
}

/// Returns `n` hourly bars from [`T0`] closing at 10, 11, 12, ….
fn steady(n: usize) -> Vec<Bar> {
    let closes: Vec<f64> = (0..n).map(|i| 10.0 + i as f64).collect();
    from_closes(&closes)
}

/// Checks that `chart.*` reads the host's chart, and that the visible range
/// defaults to the first and last bars.
#[test]
fn chart_details_come_from_the_host() {
    let src = r#"//@version=6
indicator("Chart details")
plot(color.r(chart.bg_color))
plot(color.g(chart.fg_color))
plot(chart.is_renko ? 1 : 0)
plot(chart.is_standard ? 1 : 0)
plot(chart.left_visible_bar_time)
plot(chart.right_visible_bar_time)
"#;
    let bars = steady(6);
    let p = plots(src, Env::default(), &bars);
    let firsts: Vec<f64> = p.iter().map(|s| s[0]).collect();
    assert_eq!(
        firsts,
        [19.0, 255.0, 0.0, 1.0, T0 as f64, (T0 + 5 * HOUR) as f64]
    );
    let chart = ChartInfo {
        bg_color: 0xFFFF_FFFF,
        fg_color: 0x0000_00FF,
        chart_type: ChartType::Renko,
        left_visible_bar_time: Some(T0 + 2 * HOUR),
        right_visible_bar_time: Some(T0 + 4 * HOUR),
    };
    let p = plots(src, Env::default().with_chart(chart), &bars);
    let firsts: Vec<f64> = p.iter().map(|s| s[0]).collect();
    assert_eq!(
        firsts,
        [
            255.0,
            0.0,
            1.0,
            0.0,
            (T0 + 2 * HOUR) as f64,
            (T0 + 4 * HOUR) as f64
        ]
    );
}

/// Checks `runtime.calculation.mode` against its constants.
#[test]
fn calculation_mode_comes_from_the_host() {
    let src = r#"//@version=6
indicator("Mode")
plot(runtime.calculation.mode == runtime.calculation.mode.chart ? 1 : 0)
plot(runtime.calculation.mode == runtime.calculation.mode.alert ? 1 : 0)
"#;
    let bars = steady(2);
    let p = plots(src, Env::default(), &bars);
    assert_eq!((p[0][0], p[1][0]), (1.0, 0.0));
    let env = Env::default().with_calculation_mode(CalculationMode::Alert);
    let p = plots(src, env, &bars);
    assert_eq!((p[0][0], p[1][0]), (0.0, 1.0));
}

/// Checks `request.currency_rate` with the host's rates by time, the
/// inverse pair, `currency.*` codes, and an unknown pair.
#[test]
fn currency_rates_come_from_the_host() {
    let host = Arc::new(MemoryHost::new());
    host.set_currency_rates("EUR", "USD", vec![(T0, 1.1), (T0 + 3 * HOUR, 1.2)]);
    let env = || Env::default().with_host(host.clone());
    let src = r#"//@version=6
indicator("Rates")
plot(request.currency_rate(currency.EUR, currency.USD))
plot(request.currency_rate("USD", "EUR"))
plot(request.currency_rate(currency.JPY, currency.JPY))
plot(syminfo.currency == currency.USD ? 1 : 0)
plot(request.currency_rate("GBP", "USD", true))
"#;
    let p = plots(src, env(), &steady(5));
    assert_eq!(p[0], [1.1, 1.1, 1.1, 1.2, 1.2]);
    assert!((p[1][4] - 1.0 / 1.2).abs() < 1e-12);
    assert_eq!(p[2][0], 1.0);
    assert_eq!(p[3][0], 1.0);
    assert!(p[4][0].is_nan());
    let script = compile_with(
        "//@version=6\nindicator(\"x\")\nplot(request.currency_rate(\"GBP\", \"USD\"))",
        env(),
    );
    let mut study = script.study(&Inputs::default());
    study.run(&steady(2), h1());
    assert!(study.error().is_some(), "an unknown pair stops the script");
}

/// Checks that `request.security(currency = …)` converts prices (not
/// volume) bar by bar, for another symbol from the host and for the
/// chart's own symbol, and that `syminfo.currency` follows.
#[test]
fn security_converts_prices_into_a_currency() {
    let host = Arc::new(MemoryHost::new());
    host.set_symbol(
        "TEST:XYZ",
        SymbolInfo {
            tickerid: "TEST:XYZ".into(),
            currency: "EUR".into(),
            ..SymbolInfo::default()
        },
    );
    let other = from_closes(&[20.0, 21.0, 22.0, 23.0]);
    host.set_bars("TEST:XYZ", h1(), other.clone());
    host.set_currency_rates("EUR", "USD", vec![(T0, 2.0), (T0 + 2 * HOUR, 3.0)]);
    let src = r#"//@version=6
indicator("Converted")
plot(request.security("TEST:XYZ", "60", close, currency = currency.USD))
plot(request.security("TEST:XYZ", "60", close))
plot(request.security("TEST:XYZ", "60", volume, currency = currency.USD))
plot(request.security("TEST:XYZ", "60", syminfo.currency == "USD" ? 1 : 0, currency = currency.USD))
plot(request.security(syminfo.tickerid, "60", close, currency = currency.EUR))
plot(request.security("TEST:XYZ", "60", ta.sma(close, 2), currency = currency.USD))
"#;
    let bars = steady(4);
    let p = plots(src, Env::default().with_host(host), &bars);
    assert_eq!(p[0], [40.0, 42.0, 66.0, 69.0]);
    assert_eq!(p[1], [20.0, 21.0, 22.0, 23.0]);
    assert_eq!(p[2], other.iter().map(|b| b.volume).collect::<Vec<_>>());
    assert_eq!(p[3], [1.0; 4]);
    let want = [5.0, 11.0 / 2.0, 4.0, 13.0 / 3.0];
    assert!(
        p[4].iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-9),
        "{:?}",
        p[4]
    );
    assert!(p[5][0].is_nan());
    assert_eq!(p[5][2], (42.0 + 66.0) / 2.0);
}

/// Checks `sort_field` by index and by name on arrays and matrices of
/// objects, and binary searches over a field.
#[test]
fn sort_field_sorts_objects_by_a_field() {
    let src = r#"//@version=6
indicator("Sort fields")
type Item
    float x
    string name
    int k
items = array.new<Item>()
items.push(Item.new(3.0, "c", 1))
items.push(Item.new(1.0, "a", 3))
items.push(Item.new(2.0, "b", 2))
items.sort()
plot(items.get(0).x)
items.sort(order.descending, 2)
plot(items.get(0).k)
idx = items.sort_indices(sort_field = "name")
plot(idx.get(0))
items.sort(sort_field = "x")
plot(items.binary_search(2.0, "x"))
plot(items.binary_search_leftmost(2.5, sort_field = "x"))
plot(items.binary_search_rightmost(2.5, sort_field = "x"))
m = matrix.new<Item>(3, 1)
m.set(0, 0, Item.new(1.0, "z", 0))
m.set(1, 0, Item.new(2.0, "y", 0))
m.set(2, 0, Item.new(3.0, "x", 0))
m.sort(0, order.ascending, "name")
plot(m.get(0, 0).x)
values = array.from(3.0, 1.0, 2.0)
values.sort()
plot(values.get(0))
"#;
    let p = plots(src, Env::default(), &steady(1));
    let firsts: Vec<f64> = p.iter().map(|s| s[0]).collect();
    assert_eq!(firsts, [1.0, 3.0, 0.0, 1.0, 1.0, 2.0, 3.0, 1.0]);
}

/// Checks `time()` and `time_close()` with `bars_back` (past and future
/// chart bars), `timeframe_bars_back` and the form without a time zone.
#[test]
fn time_offsets_on_the_chart_and_the_requested_timeframe() {
    let src = r#"//@version=6
indicator("Time offsets")
plot(time("D", "", 0, 1))
plot(time_close("D", timeframe_bars_back = -1))
plot(time("", bars_back = -2))
plot(time("60", "", 3))
plot(time("D", bars_back = 24))
plot(time("D", "", "UTC", 0, 2))
"#;
    let p = plots(src, Env::default(), &steady(40));
    let at = |k: usize| -> Vec<f64> { p.iter().map(|s| s[k]).collect() };
    let t = |ms: i64| ms as f64;
    assert_eq!(
        at(30),
        [
            t(T0),
            t(T0 + 3 * DAY),
            t(T0 + 32 * HOUR),
            t(T0 + 27 * HOUR),
            t(T0),
            t(T0 - DAY)
        ]
    );
    assert_eq!(at(5)[0], t(T0 - DAY));
    assert!(at(2)[4].is_nan(), "no bar 24 back yet");
}

/// Checks the `syminfo.*` details the host fills, `syminfo.root` derived
/// from futures tickers, and `na` where the host has nothing.
#[test]
fn syminfo_details_come_from_the_host() {
    let info = SymbolInfo {
        tickerid: "CME:ES1!".into(),
        kind: "futures".into(),
        details: SymbolDetails {
            session: SessionKind::Extended,
            isin: "US0000000001".into(),
            employees: Some(1200),
            target_price_high: Some(99.5),
            recommendations_total: Some(7),
            expiration_date: Some(T0),
            ..SymbolDetails::default()
        },
        ..SymbolInfo::default()
    };
    let src = r#"//@version=6
indicator("Symbol details")
plot(syminfo.root == "ES" ? 1 : 0)
plot(syminfo.session == session.extended ? 1 : 0)
plot(syminfo.isin == "US0000000001" ? 1 : 0)
plot(syminfo.employees)
plot(syminfo.target_price_high)
plot(syminfo.recommendations_total)
plot(syminfo.expiration_date)
plot(na(syminfo.current_contract) ? 1 : 0)
plot(syminfo.volumetype == "n/a" ? 1 : 0)
plot(syminfo.shareholders)
"#;
    let p = plots(src, Env::new(info), &steady(1));
    let firsts: Vec<f64> = p.iter().map(|s| s[0]).collect();
    assert_eq!(
        &firsts[..9],
        [1.0, 1.0, 1.0, 1200.0, 99.5, 7.0, T0 as f64, 1.0, 1.0]
    );
    assert!(firsts[9].is_nan());
    let contract = SymbolInfo {
        tickerid: "CME:ESZ2025".into(),
        kind: "futures".into(),
        ..SymbolInfo::default()
    };
    let p = plots(
        "//@version=6\nindicator(\"x\")\nplot(syminfo.root == \"ES\" ? 1 : 0)\nplot(syminfo.root == syminfo.ticker ? 1 : 0)",
        Env::new(contract),
        &steady(1),
    );
    assert_eq!((p[0][0], p[1][0]), (1.0, 0.0));
    let p = plots(
        "//@version=6\nindicator(\"x\")\nplot(syminfo.root == syminfo.ticker ? 1 : 0)",
        Env::default(),
        &steady(1),
    );
    assert_eq!(p[0][0], 1.0);
}

/// An exchange open 14:00–20:00 UTC on weekdays, with pre-market from
/// 10:00 and post-market until 22:00.
#[derive(Debug)]
struct TestExchange;

impl SessionCalendar for TestExchange {
    fn session(&self, day: jiff::civil::Date) -> Option<(i64, i64)> {
        if day.weekday().to_monday_one_offset() > 5 {
            return None;
        }
        let midnight = day.to_zoned(jiff::tz::TimeZone::UTC).ok()?;
        let ms = midnight.timestamp().as_millisecond();
        Some((ms + 14 * HOUR, ms + 20 * HOUR))
    }

    fn local_date(&self, ts_ms: i64) -> Option<jiff::civil::Date> {
        let ts = jiff::Timestamp::from_millisecond(ts_ms).ok()?;
        Some(ts.to_zoned(jiff::tz::TimeZone::UTC).date())
    }

    fn extended_phase(&self, ts_ms: i64) -> Option<joseph_pine::ExtendedPhase> {
        let hour = ts_ms.rem_euclid(DAY) / HOUR;
        match hour {
            10..=13 => Some(joseph_pine::ExtendedPhase::Pre),
            20..=21 => Some(joseph_pine::ExtendedPhase::Post),
            _ => None,
        }
    }
}

/// Checks that `session.isfirstbar_regular` and
/// `session.islastbar_regular` mark the regular session's first and last
/// bars, not the extended day's.
#[test]
fn regular_session_bars() {
    let src = r#"//@version=6
indicator("Regular session")
plot(session.isfirstbar_regular ? 1 : 0)
plot(session.islastbar_regular ? 1 : 0)
"#;
    // Monday 10:00 to 21:00 UTC.
    let bars: Vec<Bar> = (10..22)
        .map(|h| Bar::new(T0 + h * HOUR, 1.0, 1.0, 1.0, 1.0, 1.0))
        .collect();
    let env = Env::default().with_calendar(Arc::new(TestExchange));
    let p = plots(src, env, &bars);
    let hours_where = |s: &[f64]| -> Vec<i64> {
        s.iter()
            .enumerate()
            .filter(|(_, v)| **v == 1.0)
            .map(|(k, _)| 10 + k as i64)
            .collect()
    };
    assert_eq!(hours_where(&p[0]), [14]);
    assert_eq!(hours_where(&p[1]), [19]);
}

/// Checks ticker ids with modifiers: what `ticker.new`, `ticker.modify`,
/// `ticker.inherit` and `ticker.standard` give, and that the host serves
/// the modified series by the id it reads back.
#[test]
fn ticker_ids_carry_their_modifiers() {
    let host = Arc::new(MemoryHost::new());
    let extended = TickerId {
        session: Some(SessionKind::Extended),
        ..TickerId::plain("TEST:EXT")
    };
    host.set_bars(extended.to_string(), h1(), from_closes(&[50.0, 51.0]));
    host.set_bars("TEST:EXT", h1(), from_closes(&[40.0, 41.0]));
    let src = r#"//@version=6
indicator("Ticker ids")
plot(request.security(ticker.new("TEST", "EXT", session.extended), "60", close))
plot(request.security(ticker.new("TEST", "EXT"), "60", close))
plot(request.security(ticker.new("TEST", "EXT", session.regular), "60", close))
plot(ticker.inherit(ticker.modify("X:Y", session.extended), "A:B") == ticker.modify("A:B", session.extended) ? 1 : 0)
plot(ticker.standard(ticker.heikinashi("X:Y")) == "X:Y" ? 1 : 0)
plot(ticker.new("X", "Y") == "X:Y" ? 1 : 0)
if barstate.isfirst
    log.info(ticker.new("NASDAQ", "AAPL", session.extended, adjustment.dividends, backadjustment.on, settlement_as_close.off))
"#;
    let script = compile_with(src, Env::default().with_host(host));
    assert!(
        script
            .requests()
            .iter()
            .any(|r| r.symbol == extended.to_string()),
        "the modified series is prefetched by its id"
    );
    let mut study = script.study(&Inputs::default());
    let out = study.run(&steady(2), h1());
    assert!(study.error().is_none(), "{:?}", study.error());
    let lasts: Vec<f64> = out.plots.iter().map(|s| s[1]).collect();
    assert_eq!(lasts, [51.0, 41.0, 41.0, 1.0, 1.0, 1.0]);
    let id = TickerId::parse(&study.logs()[0].message);
    assert_eq!(id.symbol, "NASDAQ:AAPL");
    assert_eq!(id.session, Some(SessionKind::Extended));
    assert_eq!(id.adjustment.as_deref(), Some("dividends"));
    assert_eq!(id.backadjustment, Some(true));
    assert_eq!(id.settlement_as_close, Some(false));
}

/// Checks Renko bricks built from the chart's own bars and Line Break
/// lines built from another symbol's, as `request.security` sees them.
#[test]
fn non_standard_chart_bars() {
    let closes = [10.0, 11.0, 13.5, 12.5, 11.0, 10.9];
    let host = Arc::new(MemoryHost::new());
    host.set_bars(
        "TEST:LB",
        h1(),
        from_closes(&[10.0, 11.0, 12.0, 13.0, 11.5, 9.5]),
    );
    let src = r#"//@version=6
indicator("Chart types")
renko = ticker.renko(syminfo.tickerid, "Traditional", 1)
plot(request.security(renko, "60", close))
plot(request.security(renko, "60", bar_index))
plot(request.security(ticker.linebreak("TEST:LB", 3), "60", close))
plot(request.security(ticker.kagi(syminfo.tickerid, 2), "60", close))
plot(request.security(ticker.pointfigure(syminfo.tickerid, "close", "Traditional", 1, 2), "60", close))
"#;
    let p = plots(src, Env::default().with_host(host), &from_closes(&closes));
    let na = f64::NAN;
    let same = |a: &[f64], b: &[f64]| {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(x, y)| (x.is_nan() && y.is_nan()) || x == y)
    };
    assert!(
        same(&p[0], &[na, 11.0, 13.0, 13.0, 11.0, 11.0]),
        "{:?}",
        p[0]
    );
    assert!(same(&p[1], &[na, 0.0, 2.0, 2.0, 3.0, 3.0]), "{:?}", p[1]);
    assert!(
        same(&p[2], &[na, 11.0, 12.0, 13.0, 13.0, 9.5]),
        "{:?}",
        p[2]
    );
    // Kagi: up from 10 to 13.5, reversed by 2 only at 11.0.
    assert!(same(&p[3], &[na, na, na, na, 13.5, 13.5]), "{:?}", p[3]);
    // Point & Figure: an X column 10–13, reversed (two boxes) at 11.
    assert!(same(&p[4], &[na, na, na, na, 13.0, 13.0]), "{:?}", p[4]);
}

/// Checks that the declaration's other arguments reach the `Meta`, and
/// that `display.pine_screener` is a mask bit that adds and subtracts.
#[test]
fn declaration_arguments_and_the_screener_display() {
    let src = r#"//@version=6
indicator("Declared", overlay = true, scale = scale.left, explicit_plot_zorder = true, behind_chart = false, calc_bars_count = 300, max_bars_back = 50, dynamic_requests = false)
plot(close, display = display.all - display.pine_screener)
plot(close, display = display.pine_screener + display.data_window)
"#;
    let script = compile_with(src, Env::default());
    let meta = script.meta();
    let d = &meta.declaration;
    assert_eq!(d.scale, Some(Scale::Left));
    assert!(d.explicit_plot_zorder && !d.behind_chart && !d.dynamic_requests);
    assert_eq!((d.calc_bars_count, d.max_bars_back), (Some(300), Some(50)));
    assert_eq!(
        meta.plots[0].display(),
        Display::ALL.without(Display::PINE_SCREENER)
    );
    assert_eq!(
        meta.plots[1].display(),
        Display::PINE_SCREENER.union(Display::DATA_WINDOW)
    );
    let plain = compile_with(
        "//@version=6\nindicator(\"x\")\nplot(close)",
        Env::default(),
    );
    let d = &plain.meta().declaration;
    assert!(d.scale.is_none() && d.behind_chart && d.dynamic_requests);
    assert!(
        plain.meta().plots[0]
            .display()
            .contains(Display::PINE_SCREENER)
    );
}

/// Checks `alert()` frequencies on a realtime bar: `freq_all` on every
/// tick, `freq_once_per_bar` on the first tick only, and
/// `freq_once_per_bar_close` on the closing run only.
#[test]
fn alert_frequencies_on_realtime_ticks() {
    let src = r#"//@version=6
indicator("Alert frequencies")
alert("all", alert.freq_all)
alert("once")
alert("close", alert.freq_once_per_bar_close)
plot(close)
"#;
    let bars = steady(6);
    let script = compile_with(src, Env::default());
    let mut live = script.instance(&Inputs::default());
    live.recompute(&bars[..5], h1(), false);
    let last = bars[5];
    let tick = |close: f64| Bar {
        close,
        high: last.high.max(close),
        low: last.low.min(close),
        ..last
    };
    let mut seen = Vec::new();
    for c in [last.open, (last.open + last.close) / 2.0, last.close] {
        let mut b = bars[..5].to_vec();
        b.push(tick(c));
        live.update(&b, h1(), true);
        seen.push(messages(&live, 5));
    }
    live.update(&bars, h1(), false);
    seen.push(messages(&live, 5));
    assert_eq!(
        seen,
        [
            vec!["all", "once"],
            vec!["all"],
            vec!["all"],
            vec!["all", "close"]
        ]
    );
    // History reports every call, for the host to replay or ignore.
    assert_eq!(messages(&live, 2), ["all", "once", "close"]);
}

/// Returns the messages of the alerts `live` raised on bar `bar`.
fn messages(live: &joseph_pine::Instance, bar: usize) -> Vec<String> {
    live.alerts()
        .iter()
        .filter(|a| a.bar == bar)
        .map(|a| a.message.clone())
        .collect()
}

/// Checks Java-style `str.match`: look-ahead, look-behind and
/// back-references.
#[test]
fn str_match_supports_look_around_and_back_references() {
    let src = r#"//@version=6
indicator("Patterns")
plot(str.match("price=42USD", "\\d+(?=USD)") == "42" ? 1 : 0)
plot(str.match("price=42USD", "(?<=price=)\\d+") == "42" ? 1 : 0)
plot(str.match("xyzaab", "(a)\\1") == "aa" ? 1 : 0)
plot(str.match("abc", "\\d") == "" ? 1 : 0)
"#;
    let p = plots(src, Env::default(), &steady(1));
    assert!(p.iter().all(|s| s[0] == 1.0), "{p:?}");
}

/// Returns daily bars from [`T0`] for the `(open, high, low, close)` rows.
fn daily(rows: &[(f64, f64, f64, f64)]) -> Vec<Bar> {
    rows.iter()
        .enumerate()
        .map(|(i, &(o, h, l, c))| Bar::new(T0 + i as i64 * DAY, o, h, l, c, 1.0))
        .collect()
}

/// Returns the `(index, value)` pairs of the non-`na` marks in `series`.
fn marks(series: &[f64]) -> Vec<(usize, f64)> {
    series
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.is_nan())
        .map(|(i, v)| (i, *v))
        .collect()
}

/// Runs `ta.pivothigh(high, 3, 3)` and `ta.pivotlow(low, 3, 3)` over the
/// daily `rows` and returns their two plot series.
fn pivots_33(rows: &[(f64, f64, f64, f64)]) -> (Vec<f64>, Vec<f64>) {
    let src = r#"//@version=6
indicator("Pivot ties")
plot(ta.pivothigh(high, 3, 3))
plot(ta.pivotlow(low, 3, 3))
"#;
    let script = compile_with(src, Env::default());
    let mut study = script.study(&Inputs::default());
    let out = study.run(&daily(rows), Timeframe::new(1, Unit::Day));
    if let Some(e) = study.error() {
        panic!("runtime error: {e}\n--- script ---\n{src}");
    }
    (out.plots[0].clone(), out.plots[1].clone())
}

/// Checks the pivot tie rule against TradingView, verified first-party on
/// Desktop on 2026-12-16 (TWSE:0050 1D, leftbars = rightbars = 3, 494 bars,
/// zero mismatches for highs and lows): ties confirm and the LAST bar of a
/// tied group is the pivot — an older equal neighbour does not disqualify,
/// but any newer bar that is equal or better does. The rows are the real
/// 0050 daily bars around the recorded cases; a pivot prints on the bar
/// that confirms it, `rightbars` after the pivot itself.
#[test]
fn pivots_break_ties_toward_the_last_bar() {
    // HIGH 104.8 tied 2026-07-22 ≡ 2026-07-23 (rows 4 and 5): TV marks
    // only the last bar — the first is vetoed by the newer equal high, so
    // 2026-07-23 prints alone, three bars later.
    let (highs, _) = pivots_33(&[
        (105.35, 106.75, 104.55, 106.4), // 2026-07-16
        (102.9, 103.05, 100.0, 100.15),  // 2026-07-17
        (100.2, 100.6, 98.3, 99.2),      // 2026-07-20
        (100.0, 102.5, 99.85, 102.5),    // 2026-07-21
        (104.5, 104.8, 103.3, 103.85),   // 2026-07-22
        (104.25, 104.8, 102.9, 103.9),   // 2026-07-23
        (102.55, 103.05, 101.3, 101.7),  // 2026-07-24
        (101.3, 101.6, 100.05, 101.45),  // 2026-07-27
        (98.35, 98.35, 96.9, 97.15),     // 2026-07-28
        (96.95, 97.0, 91.8, 93.7),       // 2026-07-29
        (93.4, 96.0, 92.0, 93.5),        // 2026-07-30
    ]);
    assert_eq!(
        marks(&highs),
        [(8, 104.8)],
        "2026-07-23, the last of the tied group, prints alone"
    );

    // LOW 51.75 tied 2025-09-01 ≡ 2025-09-03 (rows 4 and 6): TV marks only
    // the last bar — 2025-09-01 is vetoed by the newer equal low.
    let (_, lows) = pivots_33(&[
        (52.55, 52.85, 52.3, 52.75), // 2025-08-26
        (53.0, 53.15, 52.9, 53.0),   // 2025-08-27
        (52.8, 52.9, 52.5, 52.5),    // 2025-08-28
        (52.8, 52.95, 52.5, 52.5),   // 2025-08-29
        (52.15, 52.45, 51.75, 52.0), // 2025-09-01
        (52.3, 52.5, 51.95, 52.0),   // 2025-09-02
        (51.9, 52.2, 51.75, 51.95),  // 2025-09-03
        (52.55, 52.7, 52.25, 52.3),  // 2025-09-04
        (52.7, 52.9, 52.65, 52.85),  // 2025-09-05
        (53.4, 53.55, 53.25, 53.35), // 2025-09-08
        (53.55, 53.95, 53.5, 53.9),  // 2025-09-09
        (54.4, 55.0, 54.4, 54.95),   // 2025-09-10
    ]);
    assert_eq!(
        marks(&lows),
        [(9, 51.75)],
        "2025-09-03, the last of the tied lows, prints alone"
    );

    // HIGH 104.75 tied 2026-08-05 ≡ 2026-08-10: TV marks NEITHER — 08-05 is
    // vetoed by the newer tie, 08-10 by the strictly higher 08-11..08-13 —
    // so the window holds no pivot high at all (and no 104.75 BSL pool).
    let (highs, _) = pivots_33(&[
        (93.4, 96.0, 92.0, 93.5),        // 2026-07-30
        (100.0, 102.85, 99.8, 102.85),   // 2026-07-31
        (102.0, 102.7, 101.0, 102.0),    // 2026-08-03
        (100.65, 102.25, 99.75, 100.65), // 2026-08-04
        (103.75, 104.75, 102.9, 103.8),  // 2026-08-05
        (103.25, 103.7, 102.55, 103.3),  // 2026-08-06
        (103.8, 104.0, 102.05, 102.85),  // 2026-08-07
        (103.9, 104.75, 103.5, 104.25),  // 2026-08-10
        (104.05, 104.85, 103.4, 104.6),  // 2026-08-11
        (105.0, 105.25, 104.45, 105.2),  // 2026-08-12
        (106.55, 107.0, 106.15, 106.7),  // 2026-08-13
        (107.1, 107.5, 106.05, 106.4),   // 2026-08-14
    ]);
    assert!(
        highs.iter().all(|v| v.is_nan()),
        "no member of the 104.75 tie survives: {highs:?}"
    );

    // Three-bar tie HIGH 85.1 on 2026-04-15 ≡ 04-16 ≡ 04-20: TV marks none
    // — each member is vetoed by a newer equal or higher high.
    let (highs, _) = pivots_33(&[
        (80.0, 80.8, 79.95, 80.75),  // 2026-04-10
        (80.6, 81.0, 80.4, 80.6),    // 2026-04-13
        (81.75, 83.2, 81.75, 83.1),  // 2026-04-14
        (84.1, 85.1, 83.8, 84.15),   // 2026-04-15
        (84.75, 85.1, 84.15, 85.0),  // 2026-04-16
        (84.2, 84.5, 84.0, 84.15),   // 2026-04-17
        (84.55, 85.1, 84.45, 84.55), // 2026-04-20
        (85.5, 86.1, 85.0, 86.0),    // 2026-04-21
        (85.75, 86.6, 85.55, 86.35), // 2026-04-22
        (87.65, 88.8, 85.15, 86.35), // 2026-04-23
        (87.6, 89.95, 87.55, 89.95), // 2026-04-24
    ]);
    assert!(
        highs.iter().all(|v| v.is_nan()),
        "no member of the three-bar 85.1 tie survives: {highs:?}"
    );
}
