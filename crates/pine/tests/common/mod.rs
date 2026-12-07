// SPDX-License-Identifier: MIT
//! Shared helpers for the `joseph-pine` integration tests: deterministic
//! synthetic bars, compiling and running a script, and float comparisons.
//!
//! Each test binary includes this module with `mod common;` and uses only
//! part of it, hence the `dead_code` allowance below.
#![allow(dead_code)]

use joseph_pine::{Bar, Env, Inputs, Output, Script, Timeframe, Unit};

/// 2024-01-01T00:00:00Z (a Monday) in UTC epoch milliseconds.
pub const T0: i64 = 1_704_067_200_000;

/// One hour in milliseconds.
pub const HOUR: i64 = 3_600_000;

/// One day in milliseconds.
pub const DAY: i64 = 86_400_000;

/// Index of the bar that opens after a gap of five missing hours.
pub const GAP_BAR: usize = 10;

/// Index of the flat bar (open = high = low = close).
pub const FLAT_BAR: usize = 20;

/// Index of the bar with zero volume.
pub const ZERO_VOLUME_BAR: usize = 30;

/// A small deterministic pseudo-random generator (SplitMix64).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    /// Returns a generator started from `seed`.
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// Returns the next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Returns a float uniformly drawn from `[0, 1)`.
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Returns an index uniformly drawn from `0..n` (`n` > 0).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

/// Rounds `x` to cents.
fn cents(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Returns `n` bars of a seeded random walk spaced `step` milliseconds
/// apart from [`T0`]; bar [`GAP_BAR`] opens five steps late, bar
/// [`FLAT_BAR`] is flat and bar [`ZERO_VOLUME_BAR`] has no volume.
pub fn walk(n: usize, seed: u64, step: i64) -> Vec<Bar> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(n);
    let mut close = 100.0;
    let mut time = T0;
    for i in 0..n {
        if i == GAP_BAR {
            time += 5 * step;
        }
        let open = close;
        let next = cents((open * (1.0 + (rng.unit() - 0.5) * 0.04)).max(1.0));
        let (high, low, close_now, volume) = if i == FLAT_BAR {
            (open, open, open, 500.0)
        } else {
            let high = cents(open.max(next) * (1.0 + rng.unit() * 0.01));
            let low = cents(open.min(next) * (1.0 - rng.unit() * 0.01));
            let volume = if i == ZERO_VOLUME_BAR {
                0.0
            } else {
                (100.0 + rng.unit() * 900.0).round()
            };
            (high, low, next, volume)
        };
        out.push(Bar::new(time, open, high, low, close_now, volume));
        close = close_now;
        time += step;
    }
    out
}

/// Returns `n` hourly random-walk bars from seed 7 (see [`walk`]).
pub fn hourly(n: usize) -> Vec<Bar> {
    walk(n, 7, HOUR)
}

/// Returns hourly bars from [`T0`] whose closes are `closes`, each bar
/// opening at the previous close and spanning one point either side.
pub fn from_closes(closes: &[f64]) -> Vec<Bar> {
    let mut prev = closes.first().copied().unwrap_or(0.0);
    closes
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let b = Bar::new(
                T0 + i as i64 * HOUR,
                prev,
                prev.max(c) + 1.0,
                prev.min(c) - 1.0,
                c,
                100.0 * (i as f64 + 1.0),
            );
            prev = c;
            b
        })
        .collect()
}

/// The one-hour timeframe.
pub fn h1() -> Timeframe {
    Timeframe::new(1, Unit::Hour)
}

/// Compiles `src` against the default environment, panicking with the
/// diagnostic when it fails.
pub fn compile(src: &str) -> Script {
    compile_with(src, Env::default())
}

/// Compiles `src` against `env`, panicking with the diagnostic when it fails.
pub fn compile_with(src: &str, env: Env) -> Script {
    match joseph_pine::compile(src, "test", env) {
        Ok(s) => s,
        Err(e) => panic!("compile failed: {e}\n--- script ---\n{src}"),
    }
}

/// Compiles `src` and runs it with default inputs on `bars` at `tf`,
/// panicking when the script stops with a runtime error.
pub fn run(src: &str, bars: &[Bar], tf: Timeframe) -> Output {
    let script = compile(src);
    let mut study = script.study(&Inputs::default());
    let out = study.run(bars, tf);
    if let Some(e) = study.error() {
        panic!("runtime error: {e}\n--- script ---\n{src}");
    }
    out
}

/// Runs `src` on `bars` hourly and returns its first plot.
pub fn plot0(src: &str, bars: &[Bar]) -> Vec<f64> {
    run(src, bars, h1()).plots.swap_remove(0)
}

/// Returns whether `a` and `b` are both `na` or within a relative error
/// of `tol` (absolute below 1).
pub fn close_enough(a: f64, b: f64, tol: f64) -> bool {
    if a.is_nan() || b.is_nan() {
        return a.is_nan() && b.is_nan();
    }
    (a - b).abs() <= tol * a.abs().max(b.abs()).max(1.0)
}

/// Asserts that the series `got` and `want` have the same `na` bars and
/// agree within relative error `tol` elsewhere; `what` names the series.
pub fn assert_series(what: &str, got: &[f64], want: &[f64], tol: f64) {
    assert_eq!(got.len(), want.len(), "{what}: length");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert!(
            close_enough(*g, *w, tol),
            "{what}: bar {i}: got {g}, want {w}"
        );
    }
}

/// Returns `xs` with each `None` as `na`, for writing expected series.
pub fn na_series(xs: &[Option<f64>]) -> Vec<f64> {
    xs.iter().map(|x| x.unwrap_or(f64::NAN)).collect()
}
