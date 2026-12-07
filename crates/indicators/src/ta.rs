// SPDX-License-Identifier: MIT
//! Streaming technical-analysis primitives shared by the built-ins.
//!
//! Every primitive consumes one value per bar and returns its current output.
//! A missing input (`NaN`) propagates the way charting platforms define it:
//! window functions return `NaN` until their window holds `len` values and
//! while any value in the window is missing. Exponential smoothers are seeded
//! with the simple average of their first `len` values.

use std::collections::VecDeque;

/// The missing value.
pub const NA: f64 = f64::NAN;

/// Returns `value`, or `replacement` when `value` is missing.
pub fn nz(value: f64, replacement: f64) -> f64 {
    if value.is_nan() { replacement } else { value }
}

/// Returns `numerator / denominator`, or missing when the denominator is zero.
pub fn safe_div(numerator: f64, denominator: f64) -> f64 {
    if denominator == 0.0 {
        NA
    } else {
        numerator / denominator
    }
}

/// Bounded history of the most recent values, newest last.
#[derive(Clone, Debug)]
pub struct Window {
    /// Retained values, oldest first.
    values: VecDeque<f64>,
    /// Maximum number of retained values.
    capacity: usize,
}

impl Window {
    /// Returns an empty window retaining at most `capacity` values (at least one).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            // Grow with the values rather than reserve a huge window up
            // front; results are the same.
            values: VecDeque::with_capacity(capacity.min(4096)),
            capacity,
        }
    }

    /// Appends `value`, dropping the oldest value when full.
    pub fn push(&mut self, value: f64) {
        if self.values.len() == self.capacity {
            self.values.pop_front();
        }
        self.values.push_back(value);
    }

    /// Returns the value `bars_back` bars ago (0 is the newest), or missing.
    pub fn get(&self, bars_back: usize) -> f64 {
        self.values
            .len()
            .checked_sub(bars_back + 1)
            .and_then(|index| self.values.get(index).copied())
            .unwrap_or(NA)
    }

    /// Returns whether the window holds `capacity` values.
    pub fn is_full(&self) -> bool {
        self.values.len() == self.capacity
    }

    /// Returns the number of retained values.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns whether no value has been pushed.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Iterates the retained values, oldest first.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = f64> + ExactSizeIterator + '_ {
        self.values.iter().copied()
    }

    /// Returns the retained values when the window is full and none is missing.
    pub fn complete(&self) -> Option<impl DoubleEndedIterator<Item = f64> + '_> {
        (self.is_full() && self.values.iter().all(|value| !value.is_nan())).then(|| self.iter())
    }
}

/// The value `len` bars ago.
#[derive(Clone, Debug)]
pub struct Prev {
    /// The last `len + 1` values.
    window: Window,
    /// Bars back to read.
    len: usize,
}

impl Prev {
    /// Returns a delay of `len` bars.
    pub fn new(len: usize) -> Self {
        Self {
            window: Window::new(len + 1),
            len,
        }
    }

    /// Consumes `value` and returns the value `len` bars ago, or missing.
    pub fn update(&mut self, value: f64) -> f64 {
        self.window.push(value);
        self.window.get(self.len)
    }
}

/// Difference from the value `len` bars ago.
#[derive(Clone, Debug)]
pub struct Change(Prev);

impl Change {
    /// Returns a change over `len` bars.
    pub fn new(len: usize) -> Self {
        Self(Prev::new(len))
    }

    /// Consumes `value` and returns `value` minus the value `len` bars ago.
    pub fn update(&mut self, value: f64) -> f64 {
        value - self.0.update(value)
    }
}

/// Rolling sum over `len` bars.
#[derive(Clone, Debug)]
pub struct Sum(Window);

impl Sum {
    /// Returns a rolling sum over `len` bars (at least one).
    pub fn new(len: usize) -> Self {
        Self(Window::new(len))
    }

    /// Consumes `value` and returns the sum of the last `len` values, or missing.
    pub fn update(&mut self, value: f64) -> f64 {
        self.0.push(value);
        self.0.complete().map_or(NA, Iterator::sum)
    }
}

/// Simple moving average.
#[derive(Clone, Debug)]
pub struct Sma {
    /// Rolling sum of the window.
    sum: Sum,
    /// Window length.
    len: usize,
}

impl Sma {
    /// Returns a simple moving average over `len` bars (at least one).
    pub fn new(len: usize) -> Self {
        let len = len.max(1);
        Self {
            sum: Sum::new(len),
            len,
        }
    }

    /// Consumes `value` and returns the mean of the last `len` values, or missing.
    pub fn update(&mut self, value: f64) -> f64 {
        self.sum.update(value) / self.len as f64
    }
}

/// Exponential smoothing seeded with the simple average of the first `len` values.
#[derive(Clone, Debug)]
pub struct Smooth {
    /// Weight of the newest value.
    alpha: f64,
    /// Seed average, evaluated on every bar.
    seed: Sma,
    /// Previous output.
    previous: f64,
}

impl Smooth {
    /// Returns a smoother with weight `alpha` seeded over `len` bars.
    pub fn with_alpha(alpha: f64, len: usize) -> Self {
        Self {
            alpha,
            seed: Sma::new(len),
            previous: NA,
        }
    }

    /// Returns the exponential moving average over `len` bars, alpha `2 / (len + 1)`.
    pub fn ema(len: usize) -> Self {
        let len = len.max(1);
        Self::with_alpha(2.0 / (len as f64 + 1.0), len)
    }

    /// Returns Wilder's moving average over `len` bars, alpha `1 / len`.
    pub fn rma(len: usize) -> Self {
        let len = len.max(1);
        Self::with_alpha(1.0 / len as f64, len)
    }

    /// Consumes `value` and returns the smoothed value, or missing before seeding.
    pub fn update(&mut self, value: f64) -> f64 {
        let seed = self.seed.update(value);
        self.previous = if self.previous.is_nan() {
            seed
        } else {
            self.alpha * value + (1.0 - self.alpha) * self.previous
        };
        self.previous
    }
}

/// Linearly weighted moving average; the newest value has weight `len`.
#[derive(Clone, Debug)]
pub struct Wma {
    /// The last `len` values.
    window: Window,
    /// Window length.
    len: usize,
}

impl Wma {
    /// Returns a weighted moving average over `len` bars (at least one).
    pub fn new(len: usize) -> Self {
        let len = len.max(1);
        Self {
            window: Window::new(len),
            len,
        }
    }

    /// Consumes `value` and returns the weighted mean, or missing.
    pub fn update(&mut self, value: f64) -> f64 {
        self.window.push(value);
        let Some(values) = self.window.complete() else {
            return NA;
        };
        let weighted: f64 = values
            .enumerate()
            .map(|(index, value)| (index + 1) as f64 * value)
            .sum();
        weighted / (self.len * (self.len + 1) / 2) as f64
    }
}

/// Rolling standard deviation.
#[derive(Clone, Debug)]
pub struct Stdev {
    /// The last `len` values.
    window: Window,
    /// Divide by `len` (population) instead of `len - 1` (sample).
    biased: bool,
}

impl Stdev {
    /// Returns the population standard deviation over `len` bars.
    pub fn new(len: usize) -> Self {
        Self::with_bias(len, true)
    }

    /// Returns the standard deviation over `len` bars; `biased` selects the
    /// population form, otherwise the sample form.
    pub fn with_bias(len: usize, biased: bool) -> Self {
        Self {
            window: Window::new(len),
            biased,
        }
    }

    /// Consumes `value` and returns the variance, or missing.
    pub fn variance(&mut self, value: f64) -> f64 {
        self.window.push(value);
        let len = self.window.len();
        let Some(values) = self.window.complete() else {
            return NA;
        };
        let mean = self.window.iter().sum::<f64>() / len as f64;
        let squares: f64 = values
            .map(|value| {
                let deviation = value - mean;
                // Treat rounding noise as zero so flat series give exactly zero.
                if deviation.abs() <= 1e-10 {
                    0.0
                } else {
                    deviation * deviation
                }
            })
            .sum();
        let divisor = if self.biased {
            len
        } else {
            len.saturating_sub(1).max(1)
        };
        squares / divisor as f64
    }

    /// Consumes `value` and returns the standard deviation, or missing.
    pub fn update(&mut self, value: f64) -> f64 {
        self.variance(value).sqrt()
    }
}

/// Mean absolute deviation from the simple moving average.
#[derive(Clone, Debug)]
pub struct MeanDeviation(Window);

impl MeanDeviation {
    /// Returns the mean absolute deviation over `len` bars.
    pub fn new(len: usize) -> Self {
        Self(Window::new(len))
    }

    /// Consumes `value` and returns the mean absolute deviation, or missing.
    pub fn update(&mut self, value: f64) -> f64 {
        self.0.push(value);
        let len = self.0.len() as f64;
        let Some(values) = self.0.complete() else {
            return NA;
        };
        let mean = self.0.iter().sum::<f64>() / len;
        values.map(|value| (value - mean).abs()).sum::<f64>() / len
    }
}

/// Rolling highest or lowest value and its distance in bars.
#[derive(Clone, Debug)]
pub struct Extreme {
    /// The last `len` values.
    window: Window,
    /// Track the maximum when true, otherwise the minimum.
    highest: bool,
}

impl Extreme {
    /// Returns the rolling maximum over `len` bars.
    pub fn highest(len: usize) -> Self {
        Self {
            window: Window::new(len),
            highest: true,
        }
    }

    /// Returns the rolling minimum over `len` bars.
    pub fn lowest(len: usize) -> Self {
        Self {
            window: Window::new(len),
            highest: false,
        }
    }

    /// Consumes `value` and returns the extreme and how many bars ago it
    /// occurred (newest wins ties), or missing values while the window fills.
    pub fn update_with_offset(&mut self, value: f64) -> (f64, f64) {
        self.window.push(value);
        if !self.window.is_full() {
            return (NA, NA);
        }
        let mut best = NA;
        let mut best_back = NA;
        for (back, candidate) in self.window.iter().rev().enumerate() {
            if candidate.is_nan() {
                continue;
            }
            let better = best.is_nan()
                || (self.highest && candidate > best)
                || (!self.highest && candidate < best);
            if better {
                best = candidate;
                best_back = back as f64;
            }
        }
        (best, best_back)
    }

    /// Consumes `value` and returns the extreme of the window, or missing.
    pub fn update(&mut self, value: f64) -> f64 {
        self.update_with_offset(value).0
    }
}

/// True range of a bar against the previous close.
#[derive(Clone, Debug, Default)]
pub struct TrueRange {
    /// Previous close, or missing on the first bar.
    previous_close: Option<f64>,
}

impl TrueRange {
    /// Consumes a bar's `high`, `low` and `close` and returns its true range.
    /// The first bar uses its high-low range.
    pub fn update(&mut self, high: f64, low: f64, close: f64) -> f64 {
        let range = match self.previous_close {
            None => high - low,
            Some(previous) => (high - low)
                .max((high - previous).abs())
                .max((low - previous).abs()),
        };
        self.previous_close = Some(close);
        range
    }
}

/// Average true range with Wilder smoothing.
#[derive(Clone, Debug)]
pub struct Atr {
    /// True range of each bar.
    range: TrueRange,
    /// Wilder average of the range.
    average: Smooth,
}

impl Atr {
    /// Returns the average true range over `len` bars.
    pub fn new(len: usize) -> Self {
        Self {
            range: TrueRange::default(),
            average: Smooth::rma(len),
        }
    }

    /// Consumes a bar's `high`, `low` and `close` and returns the average range.
    pub fn update(&mut self, high: f64, low: f64, close: f64) -> f64 {
        self.average.update(self.range.update(high, low, close))
    }
}

/// Relative strength index with Wilder smoothing.
#[derive(Clone, Debug)]
pub struct Rsi {
    /// One-bar change of the input.
    change: Change,
    /// Wilder average of gains.
    gains: Smooth,
    /// Wilder average of losses.
    losses: Smooth,
}

impl Rsi {
    /// Returns the relative strength index over `len` bars.
    pub fn new(len: usize) -> Self {
        Self {
            change: Change::new(1),
            gains: Smooth::rma(len),
            losses: Smooth::rma(len),
        }
    }

    /// Consumes `value` and returns the index in `[0, 100]`, or missing.
    pub fn update(&mut self, value: f64) -> f64 {
        let change = self.change.update(value);
        let gain = self
            .gains
            .update(if change.is_nan() { NA } else { change.max(0.0) });
        let loss = self.losses.update(if change.is_nan() {
            NA
        } else {
            (-change).max(0.0)
        });
        if loss == 0.0 {
            100.0
        } else if gain == 0.0 {
            0.0
        } else {
            100.0 - 100.0 / (1.0 + gain / loss)
        }
    }
}

/// Least-squares linear regression value at an offset from the newest bar.
#[derive(Clone, Debug)]
pub struct Linreg {
    /// The last `len` values.
    window: Window,
    /// Bars back from the newest bar at which to evaluate the line.
    offset: i64,
}

impl Linreg {
    /// Returns a regression over `len` bars evaluated `offset` bars back.
    pub fn new(len: usize, offset: i64) -> Self {
        Self {
            window: Window::new(len),
            offset,
        }
    }

    /// Consumes `value` and returns the fitted value, or missing.
    pub fn update(&mut self, value: f64) -> f64 {
        self.window.push(value);
        match self.fit() {
            Some((slope, intercept)) => {
                let len = self.window.len() as f64;
                intercept + slope * (len - 1.0 - self.offset as f64)
            }
            None => NA,
        }
    }

    /// Returns the slope and intercept of the line through the window, with
    /// x = 0 at the oldest value, or `None` while the window is incomplete.
    pub fn fit(&self) -> Option<(f64, f64)> {
        let values = self.window.complete()?;
        let len = self.window.len() as f64;
        let (mut sum_x, mut sum_y, mut sum_xy, mut sum_xx) = (0.0, 0.0, 0.0, 0.0);
        for (index, value) in values.enumerate() {
            let x = index as f64;
            sum_x += x;
            sum_y += value;
            sum_xy += x * value;
            sum_xx += x * x;
        }
        let denominator = len * sum_xx - sum_x * sum_x;
        let slope = if denominator == 0.0 {
            0.0
        } else {
            (len * sum_xy - sum_x * sum_y) / denominator
        };
        Some((slope, (sum_y - slope * sum_x) / len))
    }
}

/// Stochastic %K: position of a value within the rolling high-low range.
#[derive(Clone, Debug)]
pub struct Stoch {
    /// Rolling high.
    high: Extreme,
    /// Rolling low.
    low: Extreme,
}

impl Stoch {
    /// Returns a stochastic over `len` bars.
    pub fn new(len: usize) -> Self {
        Self {
            high: Extreme::highest(len),
            low: Extreme::lowest(len),
        }
    }

    /// Consumes `value`, `high` and `low` and returns %K in `[0, 100]`, or missing.
    pub fn update(&mut self, value: f64, high: f64, low: f64) -> f64 {
        let highest = self.high.update(high);
        let lowest = self.low.update(low);
        100.0 * safe_div(value - lowest, highest - lowest)
    }
}

/// Returns whether the first value crossed above the second between the
/// `previous` and `current` pairs.
pub fn crossed_over(previous: (f64, f64), current: (f64, f64)) -> bool {
    previous.0 <= previous.1 && current.0 > current.1
}

/// Returns whether the first value crossed below the second between the
/// `previous` and `current` pairs.
pub fn crossed_under(previous: (f64, f64), current: (f64, f64)) -> bool {
    previous.0 >= previous.1 && current.0 < current.1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds `values` to `step` and returns every output.
    fn run(values: &[f64], mut step: impl FnMut(f64) -> f64) -> Vec<f64> {
        values.iter().map(|value| step(*value)).collect()
    }

    /// Asserts that `actual` matches `expected`, treating missing as equal.
    fn assert_series(actual: &[f64], expected: &[f64]) {
        assert_eq!(actual.len(), expected.len());
        for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (a.is_nan() && e.is_nan()) || (a - e).abs() < 1e-9,
                "index {index}: {a} != {e}"
            );
        }
    }

    /// Checks windowed averages, their warmup and missing-value propagation.
    #[test]
    fn averages_fill_their_window_before_reporting() {
        let values = [1.0, 2.0, 3.0, 4.0, 5.0];
        let mut sma = Sma::new(3);
        assert_series(&run(&values, |v| sma.update(v)), &[NA, NA, 2.0, 3.0, 4.0]);
        let mut wma = Wma::new(3);
        let weighted = (1.0 + 4.0 + 9.0) / 6.0;
        assert_series(
            &run(&values, |v| wma.update(v)),
            &[NA, NA, weighted, weighted + 1.0, weighted + 2.0],
        );
        let mut gap = Sma::new(2);
        assert_series(
            &run(&[1.0, NA, 3.0, 5.0], |v| gap.update(v)),
            &[NA, NA, NA, 4.0],
        );
    }

    /// Checks SMA seeding and the exponential recurrences.
    #[test]
    fn smoothers_seed_with_the_simple_average() {
        let values = [2.0, 4.0, 6.0, 8.0];
        let mut ema = Smooth::ema(3);
        assert_series(&run(&values, |v| ema.update(v)), &[NA, NA, 4.0, 6.0]);
        let mut rma = Smooth::rma(3);
        assert_series(
            &run(&values, |v| rma.update(v)),
            &[NA, NA, 4.0, 4.0 + (8.0 - 4.0) / 3.0],
        );
    }

    /// Checks deviation measures, including exact zero on a flat series.
    #[test]
    fn deviations_match_their_definitions() {
        let mut population = Stdev::new(4);
        let out = run(&[2.0, 4.0, 4.0, 4.0], |v| population.update(v));
        assert_series(&out, &[NA, NA, NA, 0.75_f64.sqrt()]);
        let mut sample = Stdev::with_bias(4, false);
        let out = run(&[2.0, 4.0, 4.0, 4.0], |v| sample.update(v));
        assert!((out[3] - 1.0).abs() < 1e-12);
        let mut flat = Stdev::new(3);
        assert_eq!(run(&[0.1, 0.1, 0.1], |v| flat.update(v))[2], 0.0);
        let mut deviation = MeanDeviation::new(3);
        assert_series(
            &run(&[1.0, 2.0, 6.0], |v| deviation.update(v)),
            &[NA, NA, 2.0],
        );
    }

    /// Checks rolling extremes, tie-breaking and bar offsets.
    #[test]
    fn extremes_report_value_and_distance() {
        let mut highest = Extreme::highest(3);
        let out: Vec<_> = [1.0, 5.0, 2.0, 5.0, 0.0]
            .into_iter()
            .map(|v| highest.update_with_offset(v))
            .collect();
        assert_eq!(out[2], (5.0, 1.0));
        assert_eq!(out[3], (5.0, 0.0));
        assert_eq!(out[4], (5.0, 1.0));
        let mut lowest = Extreme::lowest(2);
        assert_series(
            &run(&[3.0, 1.0, 2.0], |v| lowest.update(v)),
            &[NA, 1.0, 1.0],
        );
    }

    /// Checks true range, its first bar and the Wilder-smoothed average.
    #[test]
    fn true_range_uses_the_previous_close() {
        let mut range = TrueRange::default();
        assert_eq!(range.update(10.0, 8.0, 9.0), 2.0);
        assert_eq!(range.update(12.0, 11.0, 11.5), 3.0);
        assert_eq!(range.update(11.0, 7.0, 8.0), 4.5);
        let mut atr = Atr::new(2);
        let out: Vec<_> = [(10.0, 8.0, 9.0), (12.0, 11.0, 11.5), (11.0, 7.0, 8.0)]
            .into_iter()
            .map(|(h, l, c)| atr.update(h, l, c))
            .collect();
        assert_series(&out, &[NA, 2.5, 2.5 * 0.5 + 4.5 * 0.5]);
    }

    /// Checks RSI bounds on one-way series and a hand-computed value.
    #[test]
    fn rsi_is_bounded_and_wilder_smoothed() {
        let mut rising = Rsi::new(2);
        assert_eq!(run(&[1.0, 2.0, 3.0, 4.0], |v| rising.update(v))[3], 100.0);
        let mut falling = Rsi::new(2);
        assert_eq!(run(&[4.0, 3.0, 2.0, 1.0], |v| falling.update(v))[3], 0.0);
        // Changes +2, -1 seed gain 1.0 and loss 0.5; then +1 gives 1.0 and 0.25.
        let mut mixed = Rsi::new(2);
        let out = run(&[10.0, 12.0, 11.0, 12.0], |v| mixed.update(v));
        assert!(out[1].is_nan());
        assert!((out[2] - (100.0 - 100.0 / 3.0)).abs() < 1e-9);
        assert!((out[3] - 80.0).abs() < 1e-9);
    }

    /// Checks regression endpoints on a line and on noisy data.
    #[test]
    fn linreg_fits_the_window() {
        let mut line = Linreg::new(3, 0);
        assert_series(
            &run(&[1.0, 3.0, 5.0, 7.0], |v| line.update(v)),
            &[NA, NA, 5.0, 7.0],
        );
        let mut lagged = Linreg::new(3, 1);
        assert_eq!(run(&[1.0, 3.0, 5.0], |v| lagged.update(v))[2], 3.0);
        let mut noisy = Linreg::new(3, 0);
        // Least squares through (0,1), (1,2), (2,6): slope 2.5, intercept 0.5.
        assert!((run(&[1.0, 2.0, 6.0], |v| noisy.update(v))[2] - 5.5).abs() < 1e-12);
    }

    /// Checks the stochastic and its zero-range case.
    #[test]
    fn stoch_locates_the_close_in_its_range() {
        let mut stoch = Stoch::new(2);
        assert!(stoch.update(5.0, 6.0, 4.0).is_nan());
        assert_eq!(stoch.update(7.0, 8.0, 5.0), 75.0);
        let mut flat = Stoch::new(1);
        assert!(flat.update(1.0, 1.0, 1.0).is_nan());
    }

    /// Checks delays, changes and crossings.
    #[test]
    fn delays_and_crossings() {
        let mut previous = Prev::new(2);
        assert_series(
            &run(&[1.0, 2.0, 3.0], |v| previous.update(v)),
            &[NA, NA, 1.0],
        );
        let mut change = Change::new(1);
        assert_series(&run(&[1.0, 4.0], |v| change.update(v)), &[NA, 3.0]);
        assert!(crossed_over((1.0, 2.0), (3.0, 2.0)));
        assert!(!crossed_over((3.0, 2.0), (4.0, 2.0)));
        assert!(crossed_under((3.0, 2.0), (1.0, 2.0)));
        assert_eq!(nz(NA, 0.0), 0.0);
        assert!(safe_div(1.0, 0.0).is_nan());
    }
}
