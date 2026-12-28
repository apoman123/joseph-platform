// SPDX-License-Identifier: MIT
//! Compile and run timings of a moderately complex indicator on 10,000
//! bars: several `ta.*` calls, a `var` array used as a rolling window, a
//! loop over it, a user function with its own state, and a few plots.
//!
//! The second benchmark drives a nested-loop `request.security`
//! expression (a volume-profile function with an inner binning loop per
//! bar) at a longer interval over a production-shaped deep feed: the
//! context's history catch-up must not exhaust the first chart bar's
//! per-bar loop budget, however deep the feed is.
//!
//! The default test bounds debug builds loosely (compile under 1 s, run
//! under 5 s; the security benchmark under 60 s); the ignored ones are
//! meant for release builds
//! (`cargo test --release -p joseph-pine --test perf -- --ignored`) and
//! bound them tightly. Both print their timings.

mod common;

use common::{HOUR, Rng, T0, h1, walk};
use joseph_pine::{Bar, Env, Inputs, MemoryHost, Timeframe, Unit};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bars in each timed run.
const BARS: usize = 10_000;

/// Chart bars of the security benchmark: the 5000-bar 5m chart the
/// per-bar loop budget was reported against.
const SECURITY_BARS: usize = 5_000;

/// The timed indicator.
const SCRIPT: &str = r#"//@version=6
indicator("Perf", overlay = false)
len = input.int(20, "Length", minval = 1)
src = input.source(close, "Source")
fast = ta.ema(src, len)
slow = ta.sma(src, len * 2)
[basis, upper, lower] = ta.bb(src, len, 2.0)
r = ta.rsi(src, 14)
a = ta.atr(14)
[m, s, h] = ta.macd(src, 12, 26, 9)
var window = array.new_float()
window.push(src)
if window.size() > 50
    window.shift()
acc = 0.0
peak = 0.0
for i = 0 to window.size() - 1
    v = window.get(i)
    acc += v * (i + 1)
    peak := math.max(peak, v)
weighted = acc / (window.size() * (window.size() + 1) / 2)
streak() =>
    var int n = 0
    n := close > open ? n + 1 : 0
    n
st = streak()
plot(fast - slow, "Spread")
plot((src - lower) / (upper - lower), "%B")
plot(r, "RSI")
plot(h, "Hist")
plot(weighted - peak + a, "Window")
plot(st, "Streak")
"#;

/// Compiles and runs [`SCRIPT`] on [`BARS`] bars and returns the compile
/// and run times.
fn timed() -> (Duration, Duration) {
    let bars = walk(BARS, 21, HOUR);
    let t = Instant::now();
    let script = joseph_pine::compile(SCRIPT, "perf", Env::default()).expect("script compiles");
    let compile = t.elapsed();
    let t = Instant::now();
    let mut study = script.study(&Inputs::default());
    let out = study.run(&bars, h1());
    let run = t.elapsed();
    assert!(study.error().is_none(), "{:?}", study.error());
    assert_eq!(out.len(), BARS);
    assert!(out.plots.iter().all(|p| p[BARS - 1].is_finite()));
    println!("compile {compile:?}, run {run:?} for {BARS} bars");
    (compile, run)
}

/// Checks the debug-build budget: compile under 1 s and run under 5 s.
#[test]
fn compiles_and_runs_ten_thousand_bars_in_debug() {
    let (compile, run) = timed();
    assert!(compile < Duration::from_secs(1), "compile took {compile:?}");
    assert!(run < Duration::from_secs(5), "run took {run:?}");
}

/// Checks the release-build budget: compile under 100 ms and run under
/// 1 s (about 0.3 s when this was written). Run it with
/// `--release -- --ignored`.
#[test]
#[ignore = "release timing; run with --release -- --ignored"]
fn compiles_and_runs_ten_thousand_bars_in_release() {
    let (compile, run) = timed();
    assert!(
        compile < Duration::from_millis(100),
        "compile took {compile:?}"
    );
    assert!(run < Duration::from_secs(1), "run took {run:?}");
}

/// The five-minute timeframe of the security benchmark's chart.
fn m5() -> Timeframe {
    Timeframe::new(5, Unit::Minute)
}

/// The nested-loop request expression of the security benchmark: a
/// volume profile with two passes over the window, an inner binning
/// loop per bar, a POC scan and a value-area walk, returning three
/// levels. Each bar's computation is small; together over a deep feed
/// they are the history catch-up the request context must survive.
const PROFILE_FN: &str = r#"
f_profile(int barCount, int rowCount, int areaPercent) =>
    float wLow = na
    float wHigh = na
    float totalVol = 0.0
    int valid = 0
    for i = 1 to barCount
        float lo = low[i]
        float hi = high[i]
        float vol = volume[i]
        if not na(lo) and not na(hi) and not na(vol) and vol > 0
            wLow := na(wLow) ? lo : math.min(wLow, lo)
            wHigh := na(wHigh) ? hi : math.max(wHigh, hi)
            totalVol += vol
            valid += 1
    float vah = na
    float poc = na
    float val = na
    if valid == barCount and totalVol > 0
        if wHigh <= wLow
            vah := math.round_to_mintick(wLow)
            poc := vah
            val := vah
        else
            float rowH = (wHigh - wLow) / rowCount
            array<float> bins = array.new<float>(rowCount, 0.0)
            for i = 1 to barCount
                float lo = low[i]
                float hi = high[i]
                float vol = volume[i]
                if hi == lo
                    int r = int(math.max(0, math.min(rowCount - 1,
                         math.floor((lo - wLow) / rowH))))
                    array.set(bins, r, array.get(bins, r) + vol)
                else
                    int first = int(math.max(0, math.min(rowCount - 1,
                         math.floor((lo - wLow) / rowH))))
                    int last = int(math.max(0, math.min(rowCount - 1,
                         math.floor((hi - wLow) / rowH))))
                    for r = first to last
                        float rLo = wLow + r * rowH
                        float rHi = rLo + rowH
                        float overlap = math.max(0.0,
                             math.min(hi, rHi) - math.max(lo, rLo))
                        array.set(bins, r,
                             array.get(bins, r) + vol * overlap / (hi - lo))
            int pocRow = 0
            float best = array.get(bins, 0)
            for r = 1 to rowCount - 1
                float v = array.get(bins, r)
                if v > best
                    best := v
                    pocRow := r
            int lowRow = pocRow
            int highRow = pocRow
            float areaVol = best
            float target = totalVol * areaPercent / 100.0
            while areaVol < target and (lowRow > 0 or highRow < rowCount - 1)
                float below = lowRow > 0 ? array.get(bins, lowRow - 1) : -1.0
                float above = highRow < rowCount - 1 ?
                     array.get(bins, highRow + 1) : -1.0
                bool takeAbove = above > below or (above == below and
                     highRow - pocRow + 1 <= pocRow - lowRow + 1)
                if takeAbove
                    highRow += 1
                    areaVol += above
                else
                    lowRow -= 1
                    areaVol += below
            vah := math.round_to_mintick(wLow + (highRow + 1) * rowH)
            poc := math.round_to_mintick(wLow + (pocRow + 0.5) * rowH)
            val := math.round_to_mintick(wLow + lowRow * rowH)
    [vah, poc, val]
"#;

/// The security benchmark's script: the 24-by-32 profile asked for at
/// the hourly interval of a five-minute chart, with `lookahead` on.
const PROFILE_SCRIPT: &str = r#"//@version=6
indicator("Security Profile", overlay = false)
"#;

/// Returns `n` hourly bars ending at `end` (the last bar opens before
/// it), a seeded walk with volume: the production-shaped deep feed a
/// `request.security` at a longer interval reads — the services load up
/// to 5000 of them and most of them predate the chart window.
fn deep_feed(n: usize, end: i64) -> Vec<Bar> {
    let start = end - n as i64 * HOUR;
    let mut rng = Rng::new(33);
    let mut close = 100.0_f64;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let time = start + i as i64 * HOUR;
        let open = close;
        close = ((open * (1.0 + (rng.unit() - 0.5) * 0.02)).max(1.0) * 100.0).round() / 100.0;
        out.push(Bar::new(
            time,
            open,
            open.max(close) * 1.01,
            open.min(close) * 0.99,
            close,
            100.0 + rng.unit() * 900.0,
        ));
    }
    out
}

/// Compiles and runs [`PROFILE_SCRIPT`] with its profile function on
/// [`SECURITY_BARS`] five-minute bars against a [`SECURITY_BARS`]-bar
/// hourly feed ending at the chart's last bar, and returns the compile
/// and run times.
fn timed_security() -> (Duration, Duration) {
    let src = format!(
        "{PROFILE_SCRIPT}{}[vah, poc, val] = request.security(syminfo.tickerid, \"60\", f_profile(24, 32, 70), lookahead = barmerge.lookahead_on)\nplot(vah, \"VAH\")\nplot(poc, \"POC\")\nplot(val, \"VAL\")\n",
        PROFILE_FN.trim_start_matches('\n')
    );
    let bars = walk(SECURITY_BARS, 21, 5 * 60 * 1000);
    let end = T0 + SECURITY_BARS as i64 * 5 * 60 * 1000;
    let host = Arc::new(MemoryHost::new());
    host.set_bars("DEMO:DEMO", h1(), deep_feed(SECURITY_BARS, end));
    let env = Env::default().with_host(host);
    let t = Instant::now();
    let script = joseph_pine::compile(&src, "perf-security", env).expect("script compiles");
    let compile = t.elapsed();
    let t = Instant::now();
    let mut study = script.study(&Inputs::default());
    let out = study.run(&bars, m5());
    let run = t.elapsed();
    // The per-bar loop budget must survive the context's history
    // catch-up: a runtime error here is the budget failing the first
    // chart bars over a deep feed.
    assert!(study.error().is_none(), "{:?}", study.error());
    assert_eq!(out.len(), SECURITY_BARS);
    assert!(
        out.plots[0].iter().any(|v| v.is_finite()),
        "the profile computed levels"
    );
    println!(
        "compile {compile:?}, run {run:?} for {SECURITY_BARS} bars with a {SECURITY_BARS}-bar hourly feed"
    );
    (compile, run)
}

/// Checks the security benchmark's debug-build budget: the nested-loop
/// request stays inside the per-bar loop budget and under 60 s.
#[test]
fn nested_loop_request_survives_a_deep_feed_in_debug() {
    let (compile, run) = timed_security();
    assert!(compile < Duration::from_secs(2), "compile took {compile:?}");
    assert!(run < Duration::from_secs(60), "run took {run:?}");
}

/// Checks the security benchmark's release-build budget: under 10 s,
/// the wall-clock limit the services give one Pine run. Run it with
/// `--release -- --ignored`.
#[test]
#[ignore = "release timing; run with --release -- --ignored"]
fn nested_loop_request_survives_a_deep_feed_in_release() {
    let (compile, run) = timed_security();
    assert!(
        compile < Duration::from_millis(500),
        "compile took {compile:?}"
    );
    assert!(run < Duration::from_secs(10), "run took {run:?}");
}
