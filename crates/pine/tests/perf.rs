// SPDX-License-Identifier: MIT
//! Compile and run timings of a moderately complex indicator on 10,000
//! bars: several `ta.*` calls, a `var` array used as a rolling window, a
//! loop over it, a user function with its own state, and a few plots.
//!
//! The default test bounds debug builds loosely (compile under 1 s, run
//! under 5 s); the ignored one is meant for release builds
//! (`cargo test --release -p joseph-pine --test perf -- --ignored`) and
//! bounds them tightly. Both print their timings.

mod common;

use common::{HOUR, h1, walk};
use joseph_pine::{Env, Inputs};
use std::time::{Duration, Instant};

/// Bars in each timed run.
const BARS: usize = 10_000;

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
