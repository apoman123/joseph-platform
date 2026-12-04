// SPDX-License-Identifier: AGPL-3.0-only
//! Cross-symbol studies that read a second instrument aligned to the chart.
//!
//! Specification: the Correlation Coefficient script bundled with OpenTern
//! v0.3.15 (MIT), crates/app/assets/scripts/correlation_coefficient.pine.
//! Implementation written from the published definition. It is an extra
//! built-in beside the 102 of the baseline registry.
//!
//! The second instrument arrives through [`Study::update_with`] under the
//! alignment contract documented on [`Study`]: same timeframe, same bar
//! start, and a missing bar stays missing.

use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, Format, LevelSpec, LineStyle, Placement, Spec, length, level, line, palette, source,
    symbol,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::ta::{NA, Window, safe_div};
use crate::{Params, clone_checkpoint};

/// Symbol the correlation compares against when the user names none.
const DEFAULT_SYMBOL: &str = "NASDAQ:GOOG";

/// Pearson correlation of the chart's and a second symbol's source over the
/// last `length` aligned bars.
#[derive(Clone)]
struct Correlation {
    /// Price source read from both series.
    source: PriceSource,
    /// Recent chart values, newest last.
    chart: Window,
    /// Recent values of the second symbol, newest last.
    other: Window,
}

impl Correlation {
    /// Returns the study configured by `params`.
    fn new(params: &Params, _context: &Context) -> Self {
        let length = params.len("length");
        Self {
            source: params.source("source"),
            chart: Window::new(length),
            other: Window::new(length),
        }
    }

    /// Returns the correlation of the full windows, or missing while either
    /// window is short, holds a missing value, or has zero variance.
    fn value(&self) -> f64 {
        if !self.chart.is_full() || !self.other.is_full() {
            return NA;
        }
        let pairs = || self.chart.iter().zip(self.other.iter());
        if pairs().any(|(x, y)| x.is_nan() || y.is_nan()) {
            return NA;
        }
        let count = self.chart.len() as f64;
        let mean_x = self.chart.iter().sum::<f64>() / count;
        let mean_y = self.other.iter().sum::<f64>() / count;
        let (mut covariance, mut variance_x, mut variance_y) = (0.0, 0.0, 0.0);
        for (x, y) in pairs() {
            let (dx, dy) = (x - mean_x, y - mean_y);
            covariance += dx * dy;
            variance_x += dx * dx;
            variance_y += dy * dy;
        }
        safe_div(covariance, (variance_x * variance_y).sqrt()).clamp(-1.0, 1.0)
    }
}

impl Study for Correlation {
    /// Consumes `bar` with no second symbol, so the window holds a gap.
    fn update(&mut self, bar: &Bar) -> Step {
        self.update_with(bar, &[])
    }

    /// Consumes `bar` and the second symbol's aligned bar in `secondary`.
    fn update_with(&mut self, bar: &Bar, secondary: &[Option<Bar>]) -> Step {
        let other = secondary
            .first()
            .copied()
            .flatten()
            .map_or(NA, |other| self.source.of(&other));
        self.chart.push(self.source.of(bar));
        self.other.push(other);
        Step::of(vec![self.value()])
    }

    clone_checkpoint!();
}

/// Returns the levels at -1, 0 and 1 that frame a correlation.
fn correlation_levels() -> Vec<LevelSpec> {
    vec![
        level("Upper", 1.0, palette::GRAY),
        LevelSpec {
            style: LineStyle::Dotted,
            ..level("Zero", 0.0, palette::GRAY)
        },
        level("Lower", -1.0, palette::GRAY),
    ]
}

/// Returns the cross-symbol built-ins.
pub(crate) fn builtins() -> Vec<Builtin> {
    vec![Builtin {
        spec: Spec {
            id: "correlation",
            name: "Correlation Coefficient",
            short_name: "CC",
            category: Category::Oscillator,
            placement: Placement::Pane,
            format: Format::Fixed { precision: 2 },
            inputs: vec![
                symbol("symbol", "Symbol", DEFAULT_SYMBOL),
                source("close"),
                length(20),
            ],
            plots: vec![line("correlation", "Correlation", palette::BLUE)],
            levels: correlation_levels(),
            fills: Vec::new(),
        },
        create: |params, context| Box::new(Correlation::new(params, context)),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::families::testing::{MINUTE_MS, assert_close, bars_from_closes};
    use crate::params::Value;
    use crate::study::{align, run_batch_aligned};

    /// Returns the correlation of 1, 2, 3 with 2, 4, 7, worked out in
    /// [`matches_hand_computed_pearson_values`].
    fn first() -> f64 {
        5.0 / (76.0f64 / 3.0).sqrt()
    }

    /// Runs `correlation` with `overrides` over `chart` against the aligned
    /// `other` series.
    fn correlate(overrides: &[(&str, Value)], chart: &[Bar], other: &[Option<Bar>]) -> Vec<f64> {
        let builtin = crate::by_id("correlation").expect("registered built-in");
        let context = Context {
            interval_ms: MINUTE_MS,
            ..Context::default()
        };
        run_batch_aligned(builtin, overrides, &context, chart, &[other])
            .expect("valid test overrides")
            .plots
            .remove(0)
    }

    /// Returns `bars` as present secondary bars.
    fn present(bars: &[Bar]) -> Vec<Option<Bar>> {
        bars.iter().copied().map(Some).collect()
    }

    /// Checks hand-computed Pearson values over a length-3 window.
    ///
    /// Window 1, 2, 3 against 2, 4, 7: means 2 and 13/3, deviations -1, 0, 1
    /// and -7/3, -1/3, 8/3, so r = 5 / sqrt(2 * 38/3) = 5 / sqrt(76/3).
    /// Window 2, 3, 5 against 4, 7, 1: means 10/3 and 4, covariance sum -6,
    /// variances 14/3 and 18, so r = -6 / sqrt(84).
    /// Window 3, 5, 4 against 7, 1, 4: means 4 and 4, deviations -1, 1, 0 and
    /// 3, -3, 0, so r = -6 / sqrt(2 * 18) = -1.
    #[test]
    fn matches_hand_computed_pearson_values() {
        let chart = bars_from_closes(&[1.0, 2.0, 3.0, 5.0, 4.0]);
        let other = bars_from_closes(&[2.0, 4.0, 7.0, 1.0, 4.0]);
        let values = correlate(&[("length", Value::Int(3))], &chart, &present(&other));
        assert_close(&values, &[NA, NA, first(), -6.0 / 84f64.sqrt(), -1.0]);
    }

    /// Checks that perfectly linear series give 1 and -1.
    #[test]
    fn linear_series_give_unit_correlation() {
        let closes = [3.0, 1.0, 4.0, 1.5, 5.0, 9.0];
        let chart = bars_from_closes(&closes);
        let up: Vec<f64> = closes.iter().map(|close| 2.0 * close + 7.0).collect();
        let down: Vec<f64> = closes.iter().map(|close| 50.0 - 3.0 * close).collect();
        let length = [("length", Value::Int(4))];
        let rising = correlate(&length, &chart, &present(&bars_from_closes(&up)));
        let falling = correlate(&length, &chart, &present(&bars_from_closes(&down)));
        assert_close(&rising, &[NA, NA, NA, 1.0, 1.0, 1.0]);
        assert_close(&falling, &[NA, NA, NA, -1.0, -1.0, -1.0]);
    }

    /// Checks that a missing secondary bar makes every window containing it
    /// missing, and that a misaligned second series is never forward-filled.
    #[test]
    fn missing_and_misaligned_secondary_bars_are_missing() {
        let chart = bars_from_closes(&[1.0, 2.0, 3.0, 5.0, 4.0, 6.0]);
        let mut other = bars_from_closes(&[2.0, 4.0, 7.0, 1.0, 4.0, 3.0]);
        // The other symbol skips the chart's fourth bar and prints one
        // half a bar later, which no chart bar starts at.
        other[3].time_ms += MINUTE_MS / 2;
        let aligned = align(&chart, &other);
        assert!(aligned[3].is_none());
        let values = correlate(&[("length", Value::Int(3))], &chart, &aligned);
        assert_close(&values, &[NA, NA, first(), NA, NA, NA]);
        // With no second series at all, nothing is computed.
        let builtin = crate::by_id("correlation").expect("registered built-in");
        let none = crate::run_batch(builtin, &[], &Context::default(), &chart).expect("defaults");
        assert!(none.plots[0].iter().all(|value| value.is_nan()));
    }

    /// Checks that a window recovers once the gap leaves it.
    #[test]
    fn recovers_after_the_gap_leaves_the_window() {
        let chart = bars_from_closes(&[1.0, 2.0, 3.0, 5.0, 4.0, 6.0, 7.0]);
        let other = bars_from_closes(&[2.0, 4.0, 7.0, 1.0, 4.0, 3.0, 2.0]);
        let mut aligned = present(&other);
        aligned[1] = None;
        let values = correlate(&[("length", Value::Int(3))], &chart, &aligned);
        assert!(values[..4].iter().all(|value| value.is_nan()));
        assert_close(&values[4..5], &[-1.0]);
    }

    /// Checks that a flat series has no defined correlation.
    #[test]
    fn zero_variance_is_missing() {
        let chart = bars_from_closes(&[1.0, 2.0, 3.0, 4.0]);
        let flat = bars_from_closes(&[5.0; 4]);
        let values = correlate(&[("length", Value::Int(3))], &chart, &present(&flat));
        assert!(values.iter().all(|value| value.is_nan()));
        let values = correlate(&[("length", Value::Int(3))], &flat, &present(&chart));
        assert!(values.iter().all(|value| value.is_nan()));
    }

    /// Checks that the source input applies to both series.
    #[test]
    fn reads_the_source_from_both_series() {
        let chart = bars_from_closes(&[1.0, 2.0, 3.0, 5.0, 4.0]);
        let other = bars_from_closes(&[2.0, 4.0, 7.0, 1.0, 4.0]);
        let by_high = correlate(
            &[("length", Value::Int(3)), ("source", Value::from("high"))],
            &chart,
            &present(&other),
        );
        let chart_highs: Vec<f64> = chart.iter().map(|bar| bar.high).collect();
        let other_highs: Vec<f64> = other.iter().map(|bar| bar.high).collect();
        let expected = correlate(
            &[("length", Value::Int(3))],
            &bars_from_closes(&chart_highs),
            &present(&bars_from_closes(&other_highs)),
        );
        assert_close(&by_high, &expected);
    }

    /// Checks that streaming with a provisional update before each bar
    /// reproduces the batch output, gaps included.
    #[test]
    fn streaming_matches_batch() {
        let closes: Vec<f64> = (0..60)
            .map(|index| 100.0 + (index as f64 * 0.7).sin() * 5.0)
            .collect();
        let others: Vec<f64> = (0..60)
            .map(|index| 50.0 + (index as f64 * 0.5).cos() * 3.0 + index as f64 * 0.1)
            .collect();
        let chart = bars_from_closes(&closes);
        let mut aligned = present(&bars_from_closes(&others));
        aligned[17] = None;
        aligned[40] = None;
        let overrides = [("length", Value::Int(10))];
        let batch = correlate(&overrides, &chart, &aligned);
        let builtin = crate::by_id("correlation").expect("registered built-in");
        let mut study = builtin
            .instantiate(&overrides, &Context::default())
            .expect("valid test overrides");
        for (index, bar) in chart.iter().enumerate() {
            let mut provisional = study.checkpoint();
            let mut forming = *bar;
            forming.close += 0.5;
            provisional.update_with(&forming, &[aligned[index]]);
            let step = study.update_with(bar, &[aligned[index]]);
            assert_close(&step.values, &batch[index..=index]);
        }
        assert!(batch[17..27].iter().all(|value| value.is_nan()));
        assert!(batch[27..40].iter().all(|value| value.is_finite()));
        assert!(batch[40..50].iter().all(|value| value.is_nan()));
    }
}
