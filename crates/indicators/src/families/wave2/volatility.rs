// SPDX-License-Identifier: AGPL-3.0-only
//! Volatility studies: Average Day Range, Relative Volatility Index,
//! Standard Error and its bands, and Volatility Stop.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/wave2.rs (MIT).
//! Implementation written from the published definitions.

use super::{BLUE_BAND, SessionClock, TEAL, bands, is_intraday, spec, styled, transparent};
use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, FillSpec, Placement, PlotStyle, Spec, float, int, length, line, palette, source,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::{Params, clone_checkpoint, ta};

/// Average Day Range: the simple average of the high-low range of the last
/// `length` days.
///
/// On daily and longer bars each bar is a day, including the current one.
/// Intraday, only completed exchange days count, so the value changes on
/// the first bar of each day, as a daily series requested without
/// lookahead behaves on history.
#[derive(Clone)]
struct AverageDayRange {
    /// Whether bars are intraday.
    intraday: bool,
    /// Detects exchange-day changes.
    clock: SessionClock,
    /// Average of completed days' ranges.
    ranges: ta::Sma,
    /// High and low of the current day so far, once a bar has been seen.
    day: Option<(f64, f64)>,
    /// Average as of the last completed day.
    value: f64,
}

impl Study for AverageDayRange {
    /// Returns the average range after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        if !self.intraday {
            return Step::of(vec![self.ranges.update(bar.high - bar.low)]);
        }
        if self.clock.starts_session(bar.time_ms) {
            if let Some((high, low)) = self.day.take() {
                self.value = self.ranges.update(high - low);
            }
            self.day = Some((bar.high, bar.low));
        } else if let Some((high, low)) = &mut self.day {
            *high = high.max(bar.high);
            *low = low.min(bar.low);
        }
        Step::of(vec![self.value])
    }

    clone_checkpoint!();
}

/// Creates an Average Day Range from `params` and the day boundaries of `context`.
fn create_adr(params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(AverageDayRange {
        intraday: is_intraday(context),
        clock: SessionClock::new(context),
        ranges: ta::Sma::new(params.len("length")),
        day: None,
        value: ta::NA,
    })
}

/// Dorsey's Relative Volatility Index: an RSI-like ratio built from the
/// standard deviation on up bars against down bars.
#[derive(Clone)]
struct RelativeVolatility {
    /// Price source measured.
    source: PriceSource,
    /// Rolling population standard deviation of the source.
    deviation: ta::Stdev,
    /// Previous source value, or missing on the first bar.
    previous: f64,
    /// Average deviation on rising bars (zero otherwise).
    up: ta::Smooth,
    /// Average deviation on other bars (zero on rising bars).
    down: ta::Smooth,
}

impl Study for RelativeVolatility {
    /// Returns the index in `[0, 100]` after `bar`, or missing when both
    /// averages are zero.
    fn update(&mut self, bar: &Bar) -> Step {
        let value = self.source.of(bar);
        let deviation = self.deviation.update(value);
        let change = value - self.previous;
        self.previous = value;
        // A missing change is neither `<= 0` nor `> 0`, so both sides take
        // the deviation, as in the published script.
        let up = self.up.update(if change <= 0.0 { 0.0 } else { deviation });
        let down = self.down.update(if change > 0.0 { 0.0 } else { deviation });
        Step::of(vec![ta::safe_div(up, up + down) * 100.0])
    }

    clone_checkpoint!();
}

/// Creates a Relative Volatility Index from `params`; `context` is unused.
fn create_rvi(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(RelativeVolatility {
        source: params.source("source"),
        deviation: ta::Stdev::new(params.len("length")),
        previous: ta::NA,
        up: ta::Smooth::ema(params.len("ema")),
        down: ta::Smooth::ema(params.len("ema")),
    })
}

/// Returns the least-squares line through the last `len` values of
/// `window` (x = 0 at the oldest), as its value at the newest bar and the
/// standard error of the estimate `sqrt(SSE / (len - 2))`, or missing
/// values while the window is incomplete or holds a missing value.
fn regression(window: &ta::Window, len: usize) -> (f64, f64) {
    if len < 3 || window.len() < len {
        return (ta::NA, ta::NA);
    }
    let values: Vec<f64> = (0..len).rev().map(|back| window.get(back)).collect();
    if values.iter().any(|value| value.is_nan()) {
        return (ta::NA, ta::NA);
    }
    let n = len as f64;
    let mean_x = (n - 1.0) / 2.0;
    let mean_y = values.iter().sum::<f64>() / n;
    let (mut covariance, mut variance) = (0.0, 0.0);
    for (x, y) in values.iter().enumerate() {
        let dx = x as f64 - mean_x;
        covariance += dx * (y - mean_y);
        variance += dx * dx;
    }
    let slope = covariance / variance;
    let intercept = mean_y - slope * mean_x;
    let squared_errors: f64 = values
        .iter()
        .enumerate()
        .map(|(x, y)| (y - (intercept + slope * x as f64)).powi(2))
        .sum();
    (
        intercept + slope * (n - 1.0),
        (squared_errors / (n - 2.0)).sqrt(),
    )
}

/// Smoothing state of Standard Error Bands.
#[derive(Clone)]
struct ErrorBands {
    /// Width of the bands in standard errors.
    multiplier: f64,
    /// Smoothed regression line.
    middle: ta::Sma,
    /// Smoothed line plus the band width.
    upper: ta::Sma,
    /// Smoothed line minus the band width.
    lower: ta::Sma,
}

/// Standard Error of a linear regression, or the regression line with
/// bands at a multiple of that error (Jon Andersen's Standard Error Bands).
#[derive(Clone)]
struct StandardError {
    /// Price source regressed.
    source: PriceSource,
    /// Recent source values.
    window: ta::Window,
    /// Regression length, at least 3.
    len: usize,
    /// Band state, or `None` for the plain error.
    bands: Option<ErrorBands>,
}

impl Study for StandardError {
    /// Returns the error, or the smoothed middle, upper and lower bands,
    /// after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        self.window.push(self.source.of(bar));
        let (line, error) = regression(&self.window, self.len);
        match &mut self.bands {
            None => Step::of(vec![error]),
            Some(bands) => {
                let width = bands.multiplier * error;
                Step::of(vec![
                    bands.middle.update(line),
                    bands.upper.update(line + width),
                    bands.lower.update(line - width),
                ])
            }
        }
    }

    clone_checkpoint!();
}

/// Returns a standard error study from `params` with optional `bands`.
fn standard_error(params: &Params, bands: Option<ErrorBands>) -> Box<dyn Study> {
    // Two points always fit exactly, so the error needs at least three.
    let len = params.len("length").max(3);
    Box::new(StandardError {
        source: params.source("source"),
        window: ta::Window::new(len),
        len,
        bands,
    })
}

/// Creates a Standard Error study from `params`; `context` is unused.
fn create_stderr(params: &Params, _context: &Context) -> Box<dyn Study> {
    standard_error(params, None)
}

/// Creates Standard Error Bands from `params`; `context` is unused.
fn create_stderr_bands(params: &Params, _context: &Context) -> Box<dyn Study> {
    let smooth = params.len("smooth");
    standard_error(
        params,
        Some(ErrorBands {
            multiplier: params.float("mult"),
            middle: ta::Sma::new(smooth),
            upper: ta::Sma::new(smooth),
            lower: ta::Sma::new(smooth),
        }),
    )
}

/// Returns the larger of `a` and `b`, or missing if either is missing.
fn max_or_missing(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        ta::NA
    } else {
        a.max(b)
    }
}

/// Returns the smaller of `a` and `b`, or missing if either is missing.
fn min_or_missing(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        ta::NA
    } else {
        a.min(b)
    }
}

/// Wilder's Volatility Stop: a trailing stop a multiple of the ATR from the
/// extreme source value of the current trend, flipping when price crosses it.
#[derive(Clone)]
struct VolatilityStop {
    /// Price source trailed.
    source: PriceSource,
    /// Average true range.
    atr: ta::Atr,
    /// Previous close for the plain true range, missing on the first bar.
    previous_close: f64,
    /// ATR multiple.
    factor: f64,
    /// Highest source value since the trend began.
    highest: f64,
    /// Lowest source value since the trend began.
    lowest: f64,
    /// Whether the trend is up.
    uptrend: bool,
    /// Current stop level, missing before the first bar.
    stop: f64,
    /// Whether the first bar has been seen.
    started: bool,
}

/// Color of the stop in an uptrend.
const STOP_UP: crate::Rgba = TEAL;
/// Color of the stop in a downtrend.
const STOP_DOWN: crate::Rgba = palette::RED;

impl Study for VolatilityStop {
    /// Returns the stop after `bar`, colored by trend.
    fn update(&mut self, bar: &Bar) -> Step {
        let value = self.source.of(bar);
        if !self.started {
            self.started = true;
            self.highest = value;
            self.lowest = value;
        }
        // Before the ATR has warmed up the plain true range stands in; it
        // is itself missing on the first bar.
        let true_range = if self.previous_close.is_nan() {
            ta::NA
        } else {
            (bar.high - bar.low)
                .max((bar.high - self.previous_close).abs())
                .max((bar.low - self.previous_close).abs())
        };
        self.previous_close = bar.close;
        let offset = ta::nz(
            self.atr.update(bar.high, bar.low, bar.close) * self.factor,
            true_range,
        );
        self.highest = max_or_missing(self.highest, value);
        self.lowest = min_or_missing(self.lowest, value);
        let candidate = if self.uptrend {
            max_or_missing(self.stop, self.highest - offset)
        } else {
            min_or_missing(self.stop, self.lowest + offset)
        };
        self.stop = ta::nz(candidate, value);
        let previous_uptrend = self.uptrend;
        self.uptrend = value - self.stop >= 0.0;
        if self.uptrend != previous_uptrend {
            self.highest = value;
            self.lowest = value;
            self.stop = if self.uptrend {
                value - offset
            } else {
                value + offset
            };
        }
        Step {
            fill_colors: Vec::new(),
            values: vec![self.stop],
            colors: vec![Some(if self.uptrend { STOP_UP } else { STOP_DOWN })],
        }
    }

    clone_checkpoint!();
}

/// Creates a Volatility Stop from `params`; `context` is unused.
fn create_volatility_stop(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(VolatilityStop {
        source: params.source("source"),
        atr: ta::Atr::new(params.len("length")),
        previous_close: ta::NA,
        factor: params.float("factor"),
        highest: ta::NA,
        lowest: ta::NA,
        uptrend: true,
        stop: ta::NA,
        started: false,
    })
}

/// Returns the built-ins of this module.
pub(super) fn builtins() -> Vec<Builtin> {
    let (rvi_levels, rvi_fills) = bands(80.0, 50.0, 20.0, transparent(palette::PURPLE, 90));
    vec![
        Builtin {
            spec: spec(
                "adr",
                "Average Day Range",
                "ADR",
                Category::Volatility,
                Placement::Pane,
                vec![length(14)],
                vec![line("adr", "ADR", palette::BLUE)],
            ),
            create: create_adr,
        },
        Builtin {
            spec: Spec {
                levels: rvi_levels,
                fills: rvi_fills,
                ..spec(
                    "rvi",
                    "Relative Volatility Index",
                    "RVI",
                    Category::Volatility,
                    Placement::Pane,
                    vec![
                        length(10),
                        source("close"),
                        int("ema", "Smoothing Length", 14, 1, 5000),
                    ],
                    vec![line("rvi", "RVI", palette::PURPLE)],
                )
            },
            create: create_rvi,
        },
        Builtin {
            spec: spec(
                "stderr",
                "Standard Error",
                "StdErr",
                Category::Volatility,
                Placement::Pane,
                vec![length(21), source("close")],
                vec![line("stderr", "Standard Error", palette::BLUE)],
            ),
            create: create_stderr,
        },
        Builtin {
            spec: Spec {
                fills: vec![FillSpec::Plots {
                    upper: 1,
                    lower: 2,
                    color: BLUE_BAND,
                }],
                ..spec(
                    "stderr_bands",
                    "Standard Error Bands",
                    "SEB",
                    Category::Volatility,
                    Placement::Overlay,
                    vec![
                        length(21),
                        source("close"),
                        float("mult", "Multiplier", 2.0, 0.01, 100.0, 0.1),
                        int("smooth", "Smoothing", 3, 1, 500),
                    ],
                    vec![
                        line("middle", "Middle", palette::BLUE),
                        line("upper", "Upper", palette::RED),
                        line("lower", "Lower", palette::RED),
                    ],
                )
            },
            create: create_stderr_bands,
        },
        Builtin {
            spec: spec(
                "volatility_stop",
                "Volatility Stop",
                "VStop",
                Category::Volatility,
                Placement::Overlay,
                vec![
                    length(20),
                    source("close"),
                    float("factor", "Multiplier", 2.0, 0.01, 100.0, 0.1),
                ],
                // The specification draws crosses; isolated markers are the
                // closest style here.
                vec![styled(
                    line("stop", "Volatility Stop", STOP_UP),
                    PlotStyle::Circles,
                )],
            ),
            create: create_volatility_stop,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::super::DAY_MS;
    use super::super::test_support::{START_MS, flat_bars, hlc_bars, run_in};
    use super::{STOP_DOWN, STOP_UP};
    use crate::bar::Bar;
    use crate::families::testing::{
        assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };
    use crate::study::Context;

    /// Returns bars starting at `START_MS` plus each `(hours, high, low)`.
    fn timed_bars(rows: &[(i64, f64, f64)]) -> Vec<Bar> {
        rows.iter()
            .map(|&(hours, high, low)| {
                let mid = (high + low) / 2.0;
                Bar::new(START_MS + hours * 3_600_000, mid, high, low, mid, 1.0)
            })
            .collect()
    }

    /// Checks the intraday Average Day Range over completed days.
    #[test]
    fn adr_averages_completed_days_intraday() {
        // Day 1 spans 8 to 12 (range 4), day 2 spans 10 to 15 (range 5).
        let bars = timed_bars(&[
            (0, 10.0, 8.0),
            (12, 12.0, 9.0),
            (24, 11.0, 10.0),
            (36, 15.0, 10.0),
            (48, 9.0, 9.0),
        ]);
        let one = run("adr", &[("length", 1.into())], &bars);
        assert_close(&one.plots[0], &[f64::NAN, f64::NAN, 4.0, 4.0, 5.0]);
        let two = run("adr", &[("length", 2.into())], &bars);
        assert_close(&two.plots[0][4..], &[4.5]);
        assert!(two.plots[0][3].is_nan());
        assert_incremental_matches_batch("adr", &[("length", 2.into())], &bars);
        let flat = run(
            "adr",
            &[("length", 1.into())],
            &timed_bars(&[(0, 1.0, 1.0), (24, 1.0, 1.0)]),
        );
        assert_close(&flat.plots[0], &[f64::NAN, 0.0]);
    }

    /// Checks that daily bars average their own ranges, current bar included.
    #[test]
    fn adr_averages_bar_ranges_on_daily_bars() {
        let daily = Context {
            interval_ms: DAY_MS,
            ..Context::default()
        };
        let bars = timed_bars(&[(0, 10.0, 8.0), (24, 13.0, 9.0), (48, 12.0, 12.0)]);
        let output = run_in("adr", &[("length", 2.into())], &daily, &bars);
        assert_close(&output.plots[0], &[f64::NAN, 3.0, 2.0]);
    }

    /// Checks the Relative Volatility Index by hand.
    #[test]
    fn rvi_splits_deviation_by_direction() {
        // Closes 1, 3, 2, 6: two-bar deviations 1, 0.5, 2. Up inputs
        // (deviation on rises) 1, 0, 2; down inputs 0, 0.5, 0. EMA(2) seeds
        // at 0.5 and 0.25 on bar 2, then 1.5 and 1/12 on bar 3.
        let bars = bars_from_closes(&[1.0, 3.0, 2.0, 6.0]);
        let overrides = [("length", 2.into()), ("ema", 2.into())];
        let output = run("rvi", &overrides, &bars);
        assert_close(
            &output.plots[0],
            &[f64::NAN, f64::NAN, 200.0 / 3.0, 1800.0 / 19.0],
        );
        assert_incremental_matches_batch("rvi", &overrides, &bars);
        let flat = run("rvi", &overrides, &bars_from_closes(&[2.0; 4]));
        assert!(flat.plots[0].iter().all(|value| value.is_nan()));
    }

    /// Checks the standard error and the bands built from it by hand.
    #[test]
    fn stderr_measures_the_regression_fit() {
        // The line through 1, 2, 6 has slope 2.5 and intercept 0.5, fitted
        // values 0.5, 3, 5.5, residuals 0.5, -1, 0.5: SSE 1.5 over one
        // degree of freedom.
        let bars = bars_from_closes(&[1.0, 2.0, 6.0]);
        let error = 1.5_f64.sqrt();
        let output = run("stderr", &[("length", 3.into())], &bars);
        assert_close(&output.plots[0], &[f64::NAN, f64::NAN, error]);
        // Lengths below three are raised to three.
        let short = run("stderr", &[("length", 1.into())], &bars);
        assert_close(&short.plots[0], &output.plots[0]);
        let overrides = [
            ("length", 3.into()),
            ("mult", 2.0.into()),
            ("smooth", 1.into()),
        ];
        let banded = run("stderr_bands", &overrides, &bars);
        assert_close(&banded.plots[0][2..], &[5.5]);
        assert_close(&banded.plots[1][2..], &[5.5 + 2.0 * error]);
        assert_close(&banded.plots[2][2..], &[5.5 - 2.0 * error]);
        let line = run(
            "stderr",
            &[("length", 3.into())],
            &bars_from_closes(&[3.0, 5.0, 7.0, 9.0]),
        );
        assert_close(&line.plots[0][2..], &[0.0, 0.0]);
        let flat = run("stderr_bands", &overrides, &bars_from_closes(&[4.0; 3]));
        assert_close(&flat.plots[1][2..], &[4.0]);
        let series = bars_from_closes(&[1.0, 2.0, 6.0, 3.0, 5.0, 4.0]);
        assert_incremental_matches_batch("stderr", &[("length", 3.into())], &series);
        let smoothed = [("length", 3.into()), ("smooth", 2.into())];
        assert_incremental_matches_batch("stderr_bands", &smoothed, &series);
        let output = run("stderr_bands", &smoothed, &series);
        assert!(output.plots[0][2].is_nan() && !output.plots[0][3].is_nan());
    }

    /// Checks the Volatility Stop's trailing, flip and colors by hand.
    #[test]
    fn volatility_stop_trails_and_flips() {
        // ATR(1) is each bar's true range: 2, 3, 4, 3. Bar 0 starts the
        // stop at the close 10; bar 1 keeps max(10, 12 - 3); bar 2 closes
        // at 9 below the stop, flipping down to 9 + 4; bar 3 trails to
        // min(13, 8 + 3).
        let bars = hlc_bars(&[
            (11.0, 9.0, 10.0),
            (13.0, 10.0, 12.0),
            (12.0, 8.0, 9.0),
            (10.0, 7.0, 8.0),
        ]);
        let overrides = [("length", 1.into()), ("factor", 1.0.into())];
        let output = run("volatility_stop", &overrides, &bars);
        assert_close(&output.plots[0], &[10.0, 10.0, 13.0, 11.0]);
        assert_eq!(
            output.colors[0],
            [
                Some(STOP_UP),
                Some(STOP_UP),
                Some(STOP_DOWN),
                Some(STOP_DOWN)
            ]
        );
        assert_incremental_matches_batch("volatility_stop", &overrides, &bars);
        // Before the ATR warms up the stop is still defined from bar 0.
        let warmup = run("volatility_stop", &[], &bars);
        assert_close(&warmup.plots[0][..1], &[10.0]);
        let flat = run("volatility_stop", &[], &flat_bars(&[(3.0, 1.0); 25]));
        assert!(flat.plots[0].iter().all(|&value| value == 3.0));
    }
}
