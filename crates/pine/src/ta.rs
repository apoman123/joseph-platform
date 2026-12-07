// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Technical analysis primitives with Pine's semantics, one value per bar.
//! Each is a small state machine: call `update` exactly once per bar, oldest
//! bar first. `na` is `f64::NAN` and propagates as Pine's does. Every type is
//! `Clone`: the runtime copies a script's state to compute the forming bar.
//!
//! Where `joseph-indicators` already has the primitive with Pine's exact
//! semantics (seeding, warm-up and `na` handling), the engine uses it, so a
//! Pine script and Joseph's built-in indicator agree bar for bar: `Sma`,
//! `Smooth` (`ema`, `rma`), `Wma`, `Stdev`, `Dev` (`MeanDeviation`),
//! `Extreme`, `Rsi`, `Linreg`, `Stoch`, `Atr`, `Prev`, `Sum` and `Change`.
//!
//! The rest is ported from OpenTern `crates/series/src/ta.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`: `Hist`, `Vwma`, `Hma`,
//! `Alma`, `Roc`, `Tr` (with `handle_na`), `Cci`, `Cum`, `FixNan`, `Mfi`,
//! `Dmi`, `Sar`, `Supertrend`, `Vwap` and `Cross`. Changes: they are built
//! on the shared primitives above, and every item is documented.

use std::collections::VecDeque;

pub use joseph_indicators::ta::{
    Atr, Change, Extreme, Linreg, MeanDeviation as Dev, NA, Prev, Rsi, Sma, Smooth, Stdev, Stoch,
    Sum, Wma, nz,
};

/// Returns Pine's `math.max`: `na` if either side is `na`.
pub fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        NA
    } else {
        a.max(b)
    }
}

/// Returns Pine's `math.min`: `na` if either side is `na`.
pub fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        NA
    } else {
        a.min(b)
    }
}

/// Returns `a / b`, or `na` when `b` is zero, as in Pine.
pub fn div(a: f64, b: f64) -> f64 {
    if b == 0.0 { NA } else { a / b }
}

/// Returns `ta.ema` over `len` bars.
pub fn ema(len: usize) -> Smooth {
    Smooth::ema(len)
}

/// Returns `ta.rma` (Wilder's smoothing) over `len` bars.
pub fn rma(len: usize) -> Smooth {
    Smooth::rma(len)
}

/// The last `cap` values of a series, newest at index 0 (Pine's `x[i]`).
#[derive(Clone, Debug)]
pub struct Hist {
    /// Values, oldest first.
    buf: VecDeque<f64>,
    /// Most values kept.
    cap: usize,
    /// Values seen so far (can exceed `cap`).
    seen: usize,
}

impl Hist {
    /// Returns an empty history keeping at most `cap` values.
    pub fn new(cap: usize) -> Hist {
        let cap = cap.max(1);
        Hist {
            // A script picks the length (`ta.sma(close, 1e15)`): grow with
            // the bars rather than reserve it all up front.
            buf: VecDeque::with_capacity(cap.min(4096)),
            cap,
            seen: 0,
        }
    }

    /// Pushes `x` as the newest value.
    pub fn push(&mut self, x: f64) {
        if self.buf.len() == self.cap {
            self.buf.pop_front();
        }
        self.buf.push_back(x);
        self.seen += 1;
    }

    /// Returns `x[i]`, or `na` before the series has that many values.
    pub fn get(&self, i: usize) -> f64 {
        if i >= self.buf.len() {
            return NA;
        }
        self.buf[self.buf.len() - 1 - i]
    }

    /// Returns the window `x[0], x[1], …, x[n-1]` once there are `n` values.
    pub fn window(&self, n: usize) -> Option<impl Iterator<Item = f64> + '_> {
        (self.buf.len() >= n && n > 0).then(|| self.buf.iter().rev().take(n).copied())
    }

    /// Returns how many values were pushed.
    pub fn seen(&self) -> usize {
        self.seen
    }
}

/// `ta.vwma`: `sma(x * volume) / sma(volume)`.
#[derive(Clone, Debug)]
pub struct Vwma {
    /// Average of price times volume.
    xv: Sma,
    /// Average volume.
    v: Sma,
}

impl Vwma {
    /// Returns a volume-weighted average over `len` bars.
    pub fn new(len: usize) -> Vwma {
        Vwma {
            xv: Sma::new(len),
            v: Sma::new(len),
        }
    }

    /// Consumes `x` and `volume` and returns the average.
    pub fn update(&mut self, x: f64, volume: f64) -> f64 {
        let a = self.xv.update(x * volume);
        let b = self.v.update(volume);
        div(a, b)
    }
}

/// `ta.hma`: `wma(2 * wma(x, len / 2) - wma(x, len), floor(sqrt(len)))`.
#[derive(Clone, Debug)]
pub struct Hma {
    /// Half-length WMA.
    half: Wma,
    /// Full-length WMA.
    full: Wma,
    /// Smoothing WMA.
    out: Wma,
}

impl Hma {
    /// Returns a Hull moving average over `len` bars (at least two).
    pub fn new(len: usize) -> Hma {
        let len = len.max(2);
        Hma {
            half: Wma::new(len / 2),
            full: Wma::new(len),
            out: Wma::new((len as f64).sqrt().floor() as usize),
        }
    }

    /// Consumes `x` and returns the average.
    pub fn update(&mut self, x: f64) -> f64 {
        let a = self.half.update(x);
        let b = self.full.update(x);
        self.out.update(2.0 * a - b)
    }
}

/// `ta.alma` (Arnaud Legoux): Gaussian weights centred at `offset`.
#[derive(Clone, Debug)]
pub struct Alma {
    /// Input history.
    h: Hist,
    /// `weights[i]` applies to `x[len - 1 - i]` (oldest first).
    weights: Vec<f64>,
    /// Sum of the weights.
    norm: f64,
}

impl Alma {
    /// Returns an ALMA over `len` bars with `offset` and `sigma`; `floor`
    /// floors the centre (Pine's `floor` argument).
    pub fn new(len: usize, offset: f64, sigma: f64, floor: bool) -> Alma {
        let len = len.max(1);
        let mut m = offset * (len as f64 - 1.0);
        if floor {
            m = m.floor();
        }
        let s = len as f64 / sigma;
        let weights: Vec<f64> = (0..len)
            .map(|i| (-(i as f64 - m).powi(2) / (2.0 * s * s)).exp())
            .collect();
        let norm = weights.iter().sum();
        Alma {
            h: Hist::new(len),
            weights,
            norm,
        }
    }

    /// Consumes `x` and returns the average.
    pub fn update(&mut self, x: f64) -> f64 {
        self.h.push(x);
        let len = self.weights.len();
        if self.h.window(len).is_none() {
            return NA;
        }
        let sum: f64 = (0..len)
            .map(|i| self.h.get(len - 1 - i) * self.weights[i])
            .sum();
        sum / self.norm
    }
}

/// `ta.roc(x, len)`: `100 * (x - x[len]) / x[len]`.
#[derive(Clone, Debug)]
pub struct Roc {
    /// The value `len` bars ago.
    prev: Prev,
}

impl Roc {
    /// Returns a rate of change over `len` bars.
    pub fn new(len: usize) -> Roc {
        Roc {
            prev: Prev::new(len),
        }
    }

    /// Consumes `x` and returns the rate of change in percent.
    pub fn update(&mut self, x: f64) -> f64 {
        let p = self.prev.update(x);
        100.0 * div(x - p, p)
    }
}

/// `ta.tr(handle_na)`: true range. On the first bar it is `high - low` with
/// `handle_na`, else `na` (the plain `ta.tr` variable).
#[derive(Clone, Debug)]
pub struct Tr {
    /// Previous close.
    prev_close: f64,
    /// Use `high - low` when there is no previous close.
    handle_na: bool,
}

impl Tr {
    /// Returns a true range; `handle_na` as Pine's argument.
    pub fn new(handle_na: bool) -> Tr {
        Tr {
            prev_close: NA,
            handle_na,
        }
    }

    /// Consumes a bar's `high`, `low` and `close` and returns its true range.
    pub fn update(&mut self, high: f64, low: f64, close: f64) -> f64 {
        let pc = self.prev_close;
        self.prev_close = close;
        if pc.is_nan() {
            if self.handle_na { high - low } else { NA }
        } else {
            (high - low).max((high - pc).abs()).max((low - pc).abs())
        }
    }
}

/// `ta.cci(src, len)`: `(src - sma) / (0.015 * dev)`.
#[derive(Clone, Debug)]
pub struct Cci {
    /// Average.
    sma: Sma,
    /// Mean deviation.
    dev: Dev,
}

impl Cci {
    /// Returns a commodity channel index over `len` bars.
    pub fn new(len: usize) -> Cci {
        Cci {
            sma: Sma::new(len),
            dev: Dev::new(len),
        }
    }

    /// Consumes `x` and returns the index.
    pub fn update(&mut self, x: f64) -> f64 {
        let ma = self.sma.update(x);
        let dev = self.dev.update(x);
        div(x - ma, 0.015 * dev)
    }
}

/// `ta.cum`: running total, `na` counted as 0.
#[derive(Clone, Debug, Default)]
pub struct Cum {
    /// Total so far.
    total: f64,
}

impl Cum {
    /// Consumes `x` and returns the running total.
    pub fn update(&mut self, x: f64) -> f64 {
        self.total += nz(x, 0.0);
        self.total
    }
}

/// `fixnan`: replaces `na` with the last non-`na` value.
#[derive(Clone, Debug)]
pub struct FixNan {
    /// Last non-`na` value.
    last: f64,
}

impl Default for FixNan {
    fn default() -> Self {
        FixNan { last: NA }
    }
}

impl FixNan {
    /// Consumes `x` and returns it, or the last non-`na` value.
    pub fn update(&mut self, x: f64) -> f64 {
        if !x.is_nan() {
            self.last = x;
        }
        self.last
    }
}

/// `ta.mfi(src, len)`.
#[derive(Clone, Debug)]
pub struct Mfi {
    /// One-bar change of the source.
    change: Change,
    /// Sum of upward money flow.
    upper: Sum,
    /// Sum of downward money flow.
    lower: Sum,
}

impl Mfi {
    /// Returns a money flow index over `len` bars.
    pub fn new(len: usize) -> Mfi {
        Mfi {
            change: Change::new(1),
            upper: Sum::new(len),
            lower: Sum::new(len),
        }
    }

    /// Consumes `src` and `volume` and returns the index.
    pub fn update(&mut self, src: f64, volume: f64) -> f64 {
        let ch = self.change.update(src);
        // Comparisons with na are false in Pine, as with NaN here.
        let up = self
            .upper
            .update(volume * if ch <= 0.0 { 0.0 } else { src });
        let down = self
            .lower
            .update(volume * if ch >= 0.0 { 0.0 } else { src });
        100.0 - 100.0 / (1.0 + up / down)
    }
}

/// `ta.dmi(di_len, adx_smoothing)`: (+DI, −DI, ADX).
#[derive(Clone, Debug)]
pub struct Dmi {
    /// Change of the high.
    up: Change,
    /// Change of the low.
    down: Change,
    /// True range without a first-bar value.
    tr: Tr,
    /// Smoothed true range.
    trur: Smooth,
    /// Smoothed +DM.
    plus_rma: Smooth,
    /// Smoothed −DM.
    minus_rma: Smooth,
    /// +DI carried over `na`.
    plus_fix: FixNan,
    /// −DI carried over `na`.
    minus_fix: FixNan,
    /// Smoothed directional index.
    adx: Smooth,
}

impl Dmi {
    /// Returns a directional movement index with `di_len` and `adx_smoothing`.
    pub fn new(di_len: usize, adx_smoothing: usize) -> Dmi {
        Dmi {
            up: Change::new(1),
            down: Change::new(1),
            tr: Tr::new(false),
            trur: rma(di_len),
            plus_rma: rma(di_len),
            minus_rma: rma(di_len),
            plus_fix: FixNan::default(),
            minus_fix: FixNan::default(),
            adx: rma(adx_smoothing),
        }
    }

    /// Consumes a bar's `high`, `low` and `close` and returns (+DI, −DI, ADX).
    pub fn update(&mut self, high: f64, low: f64, close: f64) -> (f64, f64, f64) {
        let up = self.up.update(high);
        let down = -self.down.update(low);
        let plus_dm = if up.is_nan() {
            NA
        } else if up > down && up > 0.0 {
            up
        } else {
            0.0
        };
        let minus_dm = if down.is_nan() {
            NA
        } else if down > up && down > 0.0 {
            down
        } else {
            0.0
        };
        let tr = self.tr.update(high, low, close);
        let trur = self.trur.update(tr);
        let plus = self
            .plus_fix
            .update(100.0 * self.plus_rma.update(plus_dm) / trur);
        let minus = self
            .minus_fix
            .update(100.0 * self.minus_rma.update(minus_dm) / trur);
        let sum = plus + minus;
        let adx = 100.0
            * self
                .adx
                .update((plus - minus).abs() / if sum == 0.0 { 1.0 } else { sum });
        (plus, minus, adx)
    }
}

/// `ta.sar(start, inc, max)`: Parabolic SAR, following Pine's reference
/// implementation bar for bar.
#[derive(Clone, Debug)]
pub struct Sar {
    /// Starting acceleration.
    start: f64,
    /// Acceleration step.
    inc: f64,
    /// Largest acceleration.
    max: f64,
    /// Current SAR.
    result: f64,
    /// Extreme point.
    max_min: f64,
    /// Current acceleration.
    accel: f64,
    /// SAR is below price (uptrend).
    is_below: bool,
    /// Bars seen.
    bar: usize,
    /// Recent highs.
    high: Hist,
    /// Recent lows.
    low: Hist,
    /// Recent closes.
    close: Hist,
}

impl Sar {
    /// Returns a Parabolic SAR with `start`, `inc` and `max` accelerations.
    pub fn new(start: f64, inc: f64, max: f64) -> Sar {
        Sar {
            start,
            inc,
            max,
            result: NA,
            max_min: NA,
            accel: NA,
            is_below: false,
            bar: 0,
            high: Hist::new(3),
            low: Hist::new(3),
            close: Hist::new(2),
        }
    }

    /// Consumes a bar's `high`, `low` and `close` and returns the SAR.
    pub fn update(&mut self, high: f64, low: f64, close: f64) -> f64 {
        self.high.push(high);
        self.low.push(low);
        self.close.push(close);
        let bar = self.bar;
        self.bar += 1;
        let mut first_trend_bar = false;
        if bar == 1 {
            if close > self.close.get(1) {
                self.is_below = true;
                self.max_min = high;
                self.result = self.low.get(1);
            } else {
                self.is_below = false;
                self.max_min = low;
                self.result = self.high.get(1);
            }
            first_trend_bar = true;
            self.accel = self.start;
        }
        self.result += self.accel * (self.max_min - self.result);
        if self.is_below {
            if self.result > low {
                first_trend_bar = true;
                self.is_below = false;
                self.result = high.max(self.max_min);
                self.max_min = low;
                self.accel = self.start;
            }
        } else if self.result < high {
            first_trend_bar = true;
            self.is_below = true;
            self.result = low.min(self.max_min);
            self.max_min = high;
            self.accel = self.start;
        }
        if !first_trend_bar {
            if self.is_below {
                if high > self.max_min {
                    self.max_min = high;
                    self.accel = (self.accel + self.inc).min(self.max);
                }
            } else if low < self.max_min {
                self.max_min = low;
                self.accel = (self.accel + self.inc).min(self.max);
            }
        }
        if self.is_below {
            self.result = self.result.min(self.low.get(1));
            if bar > 1 {
                self.result = self.result.min(self.low.get(2));
            }
        } else {
            self.result = self.result.max(self.high.get(1));
            if bar > 1 {
                self.result = self.result.max(self.high.get(2));
            }
        }
        self.result
    }
}

/// `ta.supertrend(factor, atr_period)`: (supertrend, direction), direction
/// -1 for an uptrend and 1 for a downtrend, as in Pine.
#[derive(Clone, Debug)]
pub struct Supertrend {
    /// ATR multiplier.
    factor: f64,
    /// Average true range.
    atr: Atr,
    /// Previous ATR.
    prev_atr: f64,
    /// Previous upper band.
    prev_upper: f64,
    /// Previous lower band.
    prev_lower: f64,
    /// Previous close.
    prev_close: f64,
    /// Previous supertrend.
    prev_st: f64,
}

impl Supertrend {
    /// Returns a supertrend with `factor` and `atr_period`.
    pub fn new(factor: f64, atr_period: usize) -> Supertrend {
        Supertrend {
            factor,
            atr: Atr::new(atr_period),
            prev_atr: NA,
            prev_upper: NA,
            prev_lower: NA,
            prev_close: NA,
            prev_st: NA,
        }
    }

    /// Consumes a bar's `high`, `low` and `close` and returns (supertrend, direction).
    pub fn update(&mut self, high: f64, low: f64, close: f64) -> (f64, f64) {
        let src = (high + low) / 2.0;
        let atr = self.atr.update(high, low, close);
        let mut upper = src + self.factor * atr;
        let mut lower = src - self.factor * atr;
        let prev_lower = nz(self.prev_lower, 0.0);
        let prev_upper = nz(self.prev_upper, 0.0);
        let pc = self.prev_close;
        lower = if lower > prev_lower || pc < prev_lower {
            lower
        } else {
            prev_lower
        };
        upper = if upper < prev_upper || pc > prev_upper {
            upper
        } else {
            prev_upper
        };
        let direction = if self.prev_atr.is_nan() {
            1.0
        } else if self.prev_st == prev_upper {
            if close > upper { -1.0 } else { 1.0 }
        } else if close < lower {
            1.0
        } else {
            -1.0
        };
        let st = if direction == -1.0 { lower } else { upper };
        self.prev_atr = atr;
        self.prev_upper = upper;
        self.prev_lower = lower;
        self.prev_close = close;
        self.prev_st = st;
        (st, direction)
    }
}

/// Anchored VWAP with its standard deviation (`ta.vwap(src, anchor, 1)`).
#[derive(Clone, Debug, Default)]
pub struct Vwap {
    /// Sum of price times volume.
    sum_pv: f64,
    /// Sum of volume.
    sum_v: f64,
    /// Sum of squared price times volume.
    sum_p2v: f64,
}

impl Vwap {
    /// Consumes `src` and `volume` and returns (vwap, stdev); `reset` starts
    /// a new anchor period.
    pub fn update(&mut self, src: f64, volume: f64, reset: bool) -> (f64, f64) {
        if reset {
            *self = Vwap::default();
        }
        if !src.is_nan() && !volume.is_nan() {
            self.sum_pv += src * volume;
            self.sum_v += volume;
            self.sum_p2v += src * src * volume;
        }
        let vwap = div(self.sum_pv, self.sum_v);
        let var = div(self.sum_p2v, self.sum_v) - vwap * vwap;
        (vwap, var.max(0.0).sqrt())
    }
}

/// `ta.crossover(a, b)` and `ta.crossunder(a, b)`.
#[derive(Clone, Debug)]
pub struct Cross {
    /// Previous `a`.
    pa: f64,
    /// Previous `b`.
    pb: f64,
}

impl Default for Cross {
    fn default() -> Self {
        Cross { pa: NA, pb: NA }
    }
}

impl Cross {
    /// Consumes `a` and `b` and returns (crossed over, crossed under).
    pub fn update(&mut self, a: f64, b: f64) -> (bool, bool) {
        let over = a > b && self.pa <= self.pb;
        let under = a < b && self.pa >= self.pb;
        self.pa = a;
        self.pb = b;
        (over, under)
    }
}

/// Tests the technical analysis primitives.
#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the true range with and without `handle_na` on the first bar.
    #[test]
    fn true_range_first_bar() {
        assert!(Tr::new(false).update(2.0, 1.0, 1.5).is_nan());
        assert_eq!(Tr::new(true).update(2.0, 1.0, 1.5), 1.0);
    }

    /// Checks that crosses need the previous pair on the other side.
    #[test]
    fn cross_needs_previous_side() {
        let mut c = Cross::default();
        assert_eq!(c.update(1.0, 2.0), (false, false));
        assert_eq!(c.update(3.0, 2.0), (true, false));
        assert_eq!(c.update(1.0, 2.0), (false, true));
    }
}
