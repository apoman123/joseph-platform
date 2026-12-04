// SPDX-License-Identifier: AGPL-3.0-only
//! Oscillators: Connors RSI, Majority Rule, Rank Correlation Index and its
//! ribbon, Relative Vigor Index, Stochastic Momentum Index, SMI Ergodic
//! Indicator and Oscillator, and Woodies CCI.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/wave2.rs (MIT).
//! Implementation written from the published definitions.

use super::{BLUE_BAND, LEVEL, MID, bands, hex, spec, styled, zero_line};
use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, FillSpec, Placement, PlotStyle, Spec, int, length, level, line, palette, source,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::{Params, clone_checkpoint, ta};

/// Connors RSI: the mean of a short RSI of price, an RSI of the up/down
/// streak, and the percent rank of the one-bar rate of change.
#[derive(Clone)]
struct ConnorsRsi {
    /// RSI of the close.
    price_rsi: ta::Rsi,
    /// RSI of the streak length.
    streak_rsi: ta::Rsi,
    /// Previous close, or missing on the first bar.
    previous: f64,
    /// Signed count of consecutive rising (positive) or falling (negative) closes.
    streak: f64,
    /// The current and previous `rank_len` rates of change, newest last.
    changes: ta::Window,
    /// Number of earlier rates of change the current one is ranked against.
    rank_len: usize,
}

impl Study for ConnorsRsi {
    /// Returns Connors RSI after the close of `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let close = bar.close;
        let price_rsi = self.price_rsi.update(close);
        // Without a previous close the bar is neither equal nor rising, so
        // it counts as falling, as in the published streak definition.
        self.streak = if close == self.previous {
            0.0
        } else if close > self.previous {
            if self.streak <= 0.0 {
                1.0
            } else {
                self.streak + 1.0
            }
        } else if self.streak >= 0.0 {
            -1.0
        } else {
            self.streak - 1.0
        };
        let streak_rsi = self.streak_rsi.update(self.streak);
        let change = 100.0 * ta::safe_div(close - self.previous, self.previous);
        self.previous = close;
        self.changes.push(change);
        let rank = if self.changes.is_full() && !change.is_nan() {
            // Missing earlier values are never counted as lower or equal.
            let lower = (1..=self.rank_len)
                .filter(|&back| self.changes.get(back) <= change)
                .count();
            100.0 * lower as f64 / self.rank_len as f64
        } else {
            ta::NA
        };
        Step::of(vec![(price_rsi + streak_rsi + rank) / 3.0])
    }

    clone_checkpoint!();
}

/// Creates a Connors RSI from `params`; `context` is unused.
fn create_crsi(params: &Params, _context: &Context) -> Box<dyn Study> {
    let rank_len = params.len("lenroc");
    Box::new(ConnorsRsi {
        price_rsi: ta::Rsi::new(params.len("lenrsi")),
        streak_rsi: ta::Rsi::new(params.len("lenupdown")),
        previous: ta::NA,
        streak: 0.0,
        changes: ta::Window::new(rank_len + 1),
        rank_len,
    })
}

/// Majority Rule: the percentage of the last `length` bars whose source rose.
#[derive(Clone)]
struct MajorityRule {
    /// Price source compared bar to bar.
    source: PriceSource,
    /// Previous source value, or missing on the first bar.
    previous: f64,
    /// Rolling count of rising bars.
    rising: ta::Sum,
    /// Window length.
    len: usize,
}

impl Study for MajorityRule {
    /// Returns the rising share in percent after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let value = self.source.of(bar);
        let rose = if value > self.previous { 1.0 } else { 0.0 };
        self.previous = value;
        Step::of(vec![100.0 * self.rising.update(rose) / self.len as f64])
    }

    clone_checkpoint!();
}

/// Creates a Majority Rule study from `params`; `context` is unused.
fn create_majority_rule(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(MajorityRule {
        source: params.source("source"),
        previous: ta::NA,
        rising: ta::Sum::new(len),
        len,
    })
}

/// Returns the Rank Correlation Index of the newest `len` values of
/// `window`: Spearman's rank correlation between time and price, times 100.
///
/// The newest bar has time rank 1 and the highest price has price rank 1,
/// so steadily rising prices give +100. Tied prices share their average
/// rank and the classic `1 - 6 sum(d^2) / (n (n^2 - 1))` form is kept, as
/// the specification does. Missing while fewer than `len` values (or any
/// missing value) are in view, and for `len` below 2.
fn rank_correlation(window: &ta::Window, len: usize) -> f64 {
    if len < 2 || window.len() < len {
        return ta::NA;
    }
    let values: Vec<f64> = (0..len).map(|back| window.get(back)).collect();
    if values.iter().any(|value| value.is_nan()) {
        return ta::NA;
    }
    let squared: f64 = values
        .iter()
        .enumerate()
        .map(|(back, &value)| {
            let higher = values.iter().filter(|&&other| other > value).count() as f64;
            let equal = values.iter().filter(|&&other| other == value).count() as f64;
            let price_rank = higher + (equal + 1.0) / 2.0;
            let time_rank = (back + 1) as f64;
            (time_rank - price_rank).powi(2)
        })
        .sum();
    let n = len as f64;
    (1.0 - 6.0 * squared / (n * (n * n - 1.0))) * 100.0
}

/// One or more Rank Correlation Indexes of a source over different lengths.
#[derive(Clone)]
struct RankCorrelation {
    /// Price source ranked.
    source: PriceSource,
    /// Recent source values, enough for the longest length.
    window: ta::Window,
    /// Length of each output, in plot order.
    lens: Vec<usize>,
}

impl Study for RankCorrelation {
    /// Returns each length's index after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        self.window.push(self.source.of(bar));
        Step::of(
            self.lens
                .iter()
                .map(|&len| rank_correlation(&self.window, len))
                .collect(),
        )
    }

    clone_checkpoint!();
}

/// Returns a rank correlation study of `source` over each of `lens`.
fn rank_correlation_study(source: PriceSource, lens: Vec<usize>) -> Box<dyn Study> {
    let longest = lens.iter().copied().max().unwrap_or(1);
    Box::new(RankCorrelation {
        source,
        window: ta::Window::new(longest),
        lens,
    })
}

/// Creates a Rank Correlation Index from `params`; `context` is unused.
fn create_rci(params: &Params, _context: &Context) -> Box<dyn Study> {
    rank_correlation_study(params.source("source"), vec![params.len("length")])
}

/// Creates an RCI Ribbon from `params`; `context` is unused.
fn create_rci_ribbon(params: &Params, _context: &Context) -> Box<dyn Study> {
    rank_correlation_study(
        params.source("source"),
        vec![
            params.len("short"),
            params.len("middle"),
            params.len("long"),
        ],
    )
}

/// Symmetrically weighted four-bar average with weights 1, 2, 2, 1.
#[derive(Clone)]
struct Swma(ta::Window);

impl Swma {
    /// Returns an empty average.
    fn new() -> Self {
        Self(ta::Window::new(4))
    }

    /// Consumes `value` and returns the weighted average of the last four
    /// values, or missing.
    fn update(&mut self, value: f64) -> f64 {
        self.0.push(value);
        if !self.0.is_full() {
            return ta::NA;
        }
        (self.0.get(0) + 2.0 * self.0.get(1) + 2.0 * self.0.get(2) + self.0.get(3)) / 6.0
    }
}

/// Relative Vigor Index: the summed, smoothed close-minus-open over the
/// summed, smoothed high-minus-low, with a smoothed signal line.
#[derive(Clone)]
struct RelativeVigor {
    /// Smoothed close minus open.
    body: Swma,
    /// Smoothed high minus low.
    range: Swma,
    /// Rolling sum of the smoothed body.
    body_sum: ta::Sum,
    /// Rolling sum of the smoothed range.
    range_sum: ta::Sum,
    /// Smoothed index, the signal line.
    signal: Swma,
}

impl Study for RelativeVigor {
    /// Returns the index and its signal after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let body = self.body_sum.update(self.body.update(bar.close - bar.open));
        let range = self.range_sum.update(self.range.update(bar.high - bar.low));
        let vigor = ta::safe_div(body, range);
        Step::of(vec![vigor, self.signal.update(vigor)])
    }

    clone_checkpoint!();
}

/// Creates a Relative Vigor Index from `params`; `context` is unused.
fn create_rvgi(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(RelativeVigor {
        body: Swma::new(),
        range: Swma::new(),
        body_sum: ta::Sum::new(len),
        range_sum: ta::Sum::new(len),
        signal: Swma::new(),
    })
}

/// Two EMAs applied in sequence, as in Blau's double smoothing.
#[derive(Clone)]
struct DoubleEma {
    /// First smoothing.
    first: ta::Smooth,
    /// Second smoothing, applied to the first.
    second: ta::Smooth,
}

impl DoubleEma {
    /// Returns an EMA over `first` bars followed by one over `second` bars.
    fn new(first: usize, second: usize) -> Self {
        Self {
            first: ta::Smooth::ema(first),
            second: ta::Smooth::ema(second),
        }
    }

    /// Consumes `value` and returns the doubly smoothed value, or missing.
    fn update(&mut self, value: f64) -> f64 {
        self.second.update(self.first.update(value))
    }
}

/// Blau's Stochastic Momentum Index: the close's distance from the middle
/// of the high-low range, doubly smoothed and scaled by half the doubly
/// smoothed range, with an EMA signal.
#[derive(Clone)]
struct StochasticMomentum {
    /// Rolling highest high.
    highest: ta::Extreme,
    /// Rolling lowest low.
    lowest: ta::Extreme,
    /// Smoothed distance from the range middle.
    relative: DoubleEma,
    /// Smoothed range.
    range: DoubleEma,
    /// Signal average of the index.
    signal: ta::Smooth,
}

impl Study for StochasticMomentum {
    /// Returns the index and its signal after `bar`; zero when the smoothed
    /// range is zero.
    fn update(&mut self, bar: &Bar) -> Step {
        let highest = self.highest.update(bar.high);
        let lowest = self.lowest.update(bar.low);
        let relative = self.relative.update(bar.close - (highest + lowest) / 2.0);
        let range = self.range.update(highest - lowest);
        let index = if range.is_nan() {
            ta::NA
        } else if range == 0.0 {
            0.0
        } else {
            relative / (range / 2.0) * 100.0
        };
        Step::of(vec![index, self.signal.update(index)])
    }

    clone_checkpoint!();
}

/// Creates a Stochastic Momentum Index from `params`; `context` is unused.
fn create_smi(params: &Params, _context: &Context) -> Box<dyn Study> {
    let (range_len, smooth_len) = (params.len("k"), params.len("d"));
    Box::new(StochasticMomentum {
        highest: ta::Extreme::highest(range_len),
        lowest: ta::Extreme::lowest(range_len),
        relative: DoubleEma::new(smooth_len, smooth_len),
        range: DoubleEma::new(smooth_len, smooth_len),
        signal: ta::Smooth::ema(params.len("ema")),
    })
}

/// Blau's SMI Ergodic: the true strength ratio of one-bar price changes
/// (doubly smoothed change over doubly smoothed absolute change, unscaled)
/// with an EMA signal, or their difference as an oscillator.
#[derive(Clone)]
struct Ergodic {
    /// One-bar change of the close.
    change: ta::Change,
    /// Smoothed change.
    momentum: DoubleEma,
    /// Smoothed absolute change.
    magnitude: DoubleEma,
    /// Signal average of the ratio.
    signal: ta::Smooth,
    /// Whether to output the ratio minus its signal instead of both lines.
    oscillator: bool,
}

impl Study for Ergodic {
    /// Returns the ratio and signal, or their difference, after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let change = self.change.update(bar.close);
        let ratio = ta::safe_div(
            self.momentum.update(change),
            self.magnitude.update(change.abs()),
        );
        let signal = self.signal.update(ratio);
        if self.oscillator {
            Step::of(vec![ratio - signal])
        } else {
            Step::of(vec![ratio, signal])
        }
    }

    clone_checkpoint!();
}

/// Returns an SMI Ergodic study from `params`, as an `oscillator` or not.
fn ergodic(params: &Params, oscillator: bool) -> Box<dyn Study> {
    let (long, short) = (params.len("long"), params.len("short"));
    Box::new(Ergodic {
        change: ta::Change::new(1),
        momentum: DoubleEma::new(long, short),
        magnitude: DoubleEma::new(long, short),
        signal: ta::Smooth::ema(params.len("signal")),
        oscillator,
    })
}

/// Creates an SMI Ergodic Indicator from `params`; `context` is unused.
fn create_smi_ergodic(params: &Params, _context: &Context) -> Box<dyn Study> {
    ergodic(params, false)
}

/// Creates an SMI Ergodic Oscillator from `params`; `context` is unused.
fn create_smi_ergodic_osc(params: &Params, _context: &Context) -> Box<dyn Study> {
    ergodic(params, true)
}

/// Commodity Channel Index: distance from the simple average in units of
/// 0.015 mean absolute deviations.
#[derive(Clone)]
struct Cci {
    /// Simple average of the input.
    average: ta::Sma,
    /// Mean absolute deviation of the input.
    deviation: ta::MeanDeviation,
}

impl Cci {
    /// Returns an index over `len` bars.
    fn new(len: usize) -> Self {
        Self {
            average: ta::Sma::new(len),
            deviation: ta::MeanDeviation::new(len),
        }
    }

    /// Consumes `value` and returns the index, or missing when the window
    /// is incomplete or has no deviation.
    fn update(&mut self, value: f64) -> f64 {
        let average = self.average.update(value);
        let deviation = self.deviation.update(value);
        ta::safe_div(value - average, 0.015 * deviation)
    }
}

/// Positive histogram color of Woodies CCI.
const CCI_POSITIVE: crate::Rgba = hex(0x26a69a);
/// Negative histogram color of Woodies CCI.
const CCI_NEGATIVE: crate::Rgba = hex(0xef5350);

/// Woodies CCI: a CCI of the typical price drawn as a colored histogram and
/// a line, plus a short "turbo" CCI.
#[derive(Clone)]
struct Woodies {
    /// Main index.
    cci: Cci,
    /// Short index.
    turbo: Cci,
}

impl Study for Woodies {
    /// Returns the histogram, turbo and main lines after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let typical = (bar.high + bar.low + bar.close) / 3.0;
        let cci = self.cci.update(typical);
        let color = if cci >= 0.0 {
            CCI_POSITIVE
        } else {
            CCI_NEGATIVE
        };
        Step {
            fill_colors: Vec::new(),
            values: vec![cci, self.turbo.update(typical), cci],
            colors: vec![Some(color), None, None],
        }
    }

    clone_checkpoint!();
}

/// Creates a Woodies CCI from `params`; `context` is unused.
fn create_woodies_cci(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Woodies {
        cci: Cci::new(params.len("cci")),
        turbo: Cci::new(params.len("turbo")),
    })
}

/// Returns `spec` with the dashed bands at `upper`, `middle` and `lower`
/// and the band fill `fill`.
fn banded(spec: Spec, upper: f64, middle: f64, lower: f64, fill: crate::Rgba) -> Spec {
    let (levels, fills) = bands(upper, middle, lower, fill);
    Spec {
        levels,
        fills,
        ..spec
    }
}

/// Returns the inputs shared by both SMI Ergodic studies.
fn ergodic_inputs() -> Vec<crate::InputSpec> {
    vec![
        int("long", "Long Length", 20, 1, 5000),
        int("short", "Short Length", 5, 1, 5000),
        int("signal", "Signal Line Length", 5, 1, 5000),
    ]
}

/// Returns the built-ins of this module.
pub(super) fn builtins() -> Vec<Builtin> {
    let purple_band = super::transparent(palette::PURPLE, 90);
    vec![
        Builtin {
            spec: banded(
                spec(
                    "crsi",
                    "Connors RSI",
                    "CRSI",
                    Category::Oscillator,
                    Placement::Pane,
                    vec![
                        int("lenrsi", "RSI Length", 3, 1, 5000),
                        int("lenupdown", "UpDown Length", 2, 1, 5000),
                        int("lenroc", "ROC Length", 100, 1, 5000),
                    ],
                    vec![line("crsi", "CRSI", palette::BLUE)],
                ),
                70.0,
                50.0,
                30.0,
                purple_band,
            ),
            create: create_crsi,
        },
        Builtin {
            spec: Spec {
                levels: vec![level("Middle", 50.0, MID)],
                ..spec(
                    "majority_rule",
                    "Majority Rule",
                    "MR",
                    Category::Oscillator,
                    Placement::Pane,
                    vec![source("close"), length(14)],
                    vec![line("mr", "MR", palette::BLUE)],
                )
            },
            create: create_majority_rule,
        },
        Builtin {
            spec: banded(
                spec(
                    "rci",
                    "Rank Correlation Index",
                    "RCI",
                    Category::Oscillator,
                    Placement::Pane,
                    vec![length(10), source("close")],
                    vec![line("rci", "RCI", palette::BLUE)],
                ),
                80.0,
                0.0,
                -80.0,
                BLUE_BAND,
            ),
            create: create_rci,
        },
        Builtin {
            spec: banded(
                spec(
                    "rci_ribbon",
                    "RCI Ribbon",
                    "RCI Ribbon",
                    Category::Oscillator,
                    Placement::Pane,
                    vec![
                        source("close"),
                        int("short", "Short RCI Length", 10, 2, 5000),
                        int("middle", "Middle RCI Length", 30, 2, 5000),
                        int("long", "Long RCI Length", 50, 2, 5000),
                    ],
                    vec![
                        line("short", "Short RCI", hex(0xf44336)),
                        line("middle", "Middle RCI", palette::BLUE),
                        line("long", "Long RCI", hex(0x43a047)),
                    ],
                ),
                80.0,
                0.0,
                -80.0,
                BLUE_BAND,
            ),
            create: create_rci_ribbon,
        },
        Builtin {
            spec: spec(
                "rvgi",
                "Relative Vigor Index",
                "RVGI",
                Category::Oscillator,
                Placement::Pane,
                vec![length(10)],
                vec![
                    line("rvgi", "RVGI", hex(0x008000)),
                    line("signal", "Signal", hex(0xff0000)),
                ],
            ),
            create: create_rvgi,
        },
        Builtin {
            spec: Spec {
                levels: vec![
                    level("Upper Band", 40.0, LEVEL),
                    level("Lower Band", -40.0, LEVEL),
                ],
                fills: vec![FillSpec::Levels {
                    upper: 0,
                    lower: 1,
                    color: BLUE_BAND,
                }],
                ..spec(
                    "smi",
                    "Stochastic Momentum Index",
                    "SMI",
                    Category::Oscillator,
                    Placement::Pane,
                    vec![
                        int("k", "%K Length", 10, 1, 5000),
                        int("d", "%D Length", 3, 1, 5000),
                        int("ema", "EMA Length", 10, 1, 5000),
                    ],
                    vec![
                        line("smi", "SMI", palette::BLUE),
                        line("ema", "SMI-based EMA", palette::ORANGE),
                    ],
                )
            },
            create: create_smi,
        },
        Builtin {
            spec: Spec {
                levels: vec![zero_line()],
                ..spec(
                    "smi_ergodic",
                    "SMI Ergodic Indicator",
                    "SMII",
                    Category::Oscillator,
                    Placement::Pane,
                    ergodic_inputs(),
                    vec![
                        line("smi", "SMI", palette::BLUE),
                        line("signal", "Signal", palette::ORANGE),
                    ],
                )
            },
            create: create_smi_ergodic,
        },
        Builtin {
            spec: Spec {
                levels: vec![zero_line()],
                ..spec(
                    "smi_ergodic_osc",
                    "SMI Ergodic Oscillator",
                    "SMIO",
                    Category::Oscillator,
                    Placement::Pane,
                    ergodic_inputs(),
                    vec![styled(
                        line("osc", "SMI Ergodic Oscillator", hex(0xff5252)),
                        PlotStyle::Histogram,
                    )],
                )
            },
            create: create_smi_ergodic_osc,
        },
        Builtin {
            spec: Spec {
                levels: vec![
                    level("Zero", 0.0, MID),
                    level("100", 100.0, LEVEL),
                    level("-100", -100.0, LEVEL),
                    level("200", 200.0, LEVEL),
                    level("-200", -200.0, LEVEL),
                ],
                ..spec(
                    "woodies_cci",
                    "Woodies CCI",
                    "Woodies CCI",
                    Category::Oscillator,
                    Placement::Pane,
                    vec![
                        int("cci", "CCI Length", 14, 1, 5000),
                        int("turbo", "CCI Turbo Length", 6, 1, 5000),
                    ],
                    vec![
                        styled(
                            line("histogram", "CCI Histogram", CCI_POSITIVE),
                            PlotStyle::Histogram,
                        ),
                        line("turbo", "CCI Turbo", palette::ORANGE),
                        line("cci", "CCI", palette::BLUE),
                    ],
                )
            },
            create: create_woodies_cci,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{flat_bars, hlc_bars};
    use super::{CCI_NEGATIVE, CCI_POSITIVE};
    use crate::bar::Bar;
    use crate::families::testing::{
        assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };

    /// Checks Connors RSI's three parts on a hand-computed series.
    #[test]
    fn crsi_averages_rsi_streak_and_rank() {
        // With one-bar RSIs each part is 100 on a rise and 0 on a fall.
        // Closes 10, 11, 12, 11, 11.5 give streaks -1, 1, 2, -1, 1 and
        // rates of change -, 10, 9.09, -8.33, 4.55; the latest is above
        // one of the two before it, a rank of 50.
        let bars = bars_from_closes(&[10.0, 11.0, 12.0, 11.0, 11.5]);
        let overrides = [
            ("lenrsi", 1.into()),
            ("lenupdown", 1.into()),
            ("lenroc", 2.into()),
        ];
        let output = run("crsi", &overrides, &bars);
        // Bar 2's rank counts the missing first change as not lower: 0.
        assert_close(
            &output.plots[0],
            &[f64::NAN, f64::NAN, 200.0 / 3.0, 0.0, 250.0 / 3.0],
        );
        assert_incremental_matches_batch("crsi", &overrides, &bars);
        // A flat series has RSIs of 100 and every change ties for rank 100.
        let flat = run("crsi", &overrides, &bars_from_closes(&[5.0; 4]));
        assert_close(&flat.plots[0][3..], &[100.0]);
        let defaults = run("crsi", &[], &bars_from_closes(&[1.0; 102]));
        assert!(defaults.plots[0][99].is_nan() && !defaults.plots[0][100].is_nan());
    }

    /// Checks Majority Rule's rising share, warmup and flat series.
    #[test]
    fn majority_rule_counts_rising_bars() {
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 2.0]);
        let overrides = [("length", 2.into())];
        let output = run("majority_rule", &overrides, &bars);
        assert_close(&output.plots[0], &[f64::NAN, 50.0, 100.0, 50.0]);
        let flat = run("majority_rule", &overrides, &bars_from_closes(&[1.0; 3]));
        assert_close(&flat.plots[0], &[f64::NAN, 0.0, 0.0]);
        assert_incremental_matches_batch("majority_rule", &overrides, &bars);
    }

    /// Checks the rank correlation on rising, falling, mixed and flat data.
    #[test]
    fn rci_correlates_price_rank_with_time() {
        let overrides = [("length", 3.into())];
        let rising = run("rci", &overrides, &bars_from_closes(&[1.0, 2.0, 3.0]));
        assert_close(&rising.plots[0], &[f64::NAN, f64::NAN, 100.0]);
        let falling = run("rci", &overrides, &bars_from_closes(&[3.0, 2.0, 1.0]));
        assert_close(&falling.plots[0][2..], &[-100.0]);
        // Newest first 2, 3, 1: price ranks 2, 1, 3 against time ranks
        // 1, 2, 3, so sum(d^2) = 2 and 1 - 12/24 = 0.5.
        let mixed = run("rci", &overrides, &bars_from_closes(&[1.0, 3.0, 2.0]));
        assert_close(&mixed.plots[0][2..], &[50.0]);
        // Flat prices all take the middle rank 2: the same sum of 2.
        let flat = run("rci", &overrides, &bars_from_closes(&[4.0; 3]));
        assert_close(&flat.plots[0][2..], &[50.0]);
        let single = run(
            "rci",
            &[("length", 1.into())],
            &bars_from_closes(&[1.0, 2.0]),
        );
        assert!(single.plots[0].iter().all(|value| value.is_nan()));
        let bars = bars_from_closes(&[5.0, 3.0, 4.0, 8.0, 1.0, 2.0]);
        assert_incremental_matches_batch("rci", &overrides, &bars);
    }

    /// Checks that each ribbon line equals the index of its length.
    #[test]
    fn rci_ribbon_runs_three_lengths() {
        let bars = bars_from_closes(&[5.0, 3.0, 4.0, 8.0, 1.0, 2.0, 7.0]);
        let overrides = [
            ("short", 2.into()),
            ("middle", 3.into()),
            ("long", 5.into()),
        ];
        let ribbon = run("rci_ribbon", &overrides, &bars);
        for (plot, len) in [2, 3, 5].into_iter().enumerate() {
            let single = run("rci", &[("length", len.into())], &bars);
            assert_close(&ribbon.plots[plot], &single.plots[0]);
        }
        assert!(ribbon.plots[2][3].is_nan() && !ribbon.plots[2][4].is_nan());
        assert_incremental_matches_batch("rci_ribbon", &overrides, &bars);
    }

    /// Checks the Relative Vigor Index and its signal by hand.
    #[test]
    fn rvgi_smooths_body_over_range() {
        // Bodies 1, 2, 3, 4, 4, 4, 4 over ranges of 5. With length 1 the
        // index is the 1-2-2-1 average of the bodies over 5: 15/30, 20/30,
        // 23/30, 24/30; the signal averages those four: 125/180.
        let bars: Vec<Bar> = [1.0, 2.0, 3.0, 4.0, 4.0, 4.0, 4.0]
            .into_iter()
            .enumerate()
            .map(|(index, body)| Bar::new(index as i64, 10.0, 14.5, 9.5, 10.0 + body, 1.0))
            .collect();
        let overrides = [("length", 1.into())];
        let output = run("rvgi", &overrides, &bars);
        let nan = f64::NAN;
        assert_close(
            &output.plots[0],
            &[nan, nan, nan, 0.5, 20.0 / 30.0, 23.0 / 30.0, 0.8],
        );
        assert_close(
            &output.plots[1],
            &[nan, nan, nan, nan, nan, nan, 25.0 / 36.0],
        );
        assert_incremental_matches_batch("rvgi", &overrides, &bars);
        // Bars without range divide by zero.
        let flat = run("rvgi", &overrides, &flat_bars(&[(1.0, 1.0); 5]));
        assert!(flat.plots[0].iter().all(|value| value.is_nan()));
    }

    /// Checks the Stochastic Momentum Index by hand and on a flat range.
    #[test]
    fn smi_scales_smoothed_distance_by_half_range() {
        // Distances from the bar middle 1, -2, 2 over a range of 4. EMA(2)
        // gives -1/2 then 7/6, whose EMA(2) seeds at 1/3; the range stays
        // 4, so SMI = (1/3) / 2 * 100.
        let bars = hlc_bars(&[(12.0, 8.0, 11.0), (14.0, 10.0, 10.0), (13.0, 9.0, 13.0)]);
        let overrides = [("k", 1.into()), ("d", 2.into()), ("ema", 1.into())];
        let output = run("smi", &overrides, &bars);
        assert_close(&output.plots[0], &[f64::NAN, f64::NAN, 50.0 / 3.0]);
        assert_close(&output.plots[1], &output.plots[0].clone());
        assert_incremental_matches_batch("smi", &overrides, &bars);
        let flat = run("smi", &overrides, &flat_bars(&[(3.0, 1.0); 4]));
        assert_close(&flat.plots[0], &[f64::NAN, f64::NAN, 0.0, 0.0]);
    }

    /// Checks the SMI Ergodic ratio, signal and oscillator by hand.
    #[test]
    fn smi_ergodic_ratios_smoothed_changes() {
        // Changes 2, -1, 3. EMA(2) of the change: 1/2, then 13/6; of its
        // magnitude: 3/2, then 5/2. Ratios 1/3 and 13/15; signal EMA(2)
        // seeds at 3/5, so the oscillator is 13/15 - 3/5 = 4/15.
        let bars = bars_from_closes(&[10.0, 12.0, 11.0, 14.0]);
        let overrides = [
            ("long", 2.into()),
            ("short", 1.into()),
            ("signal", 2.into()),
        ];
        let output = run("smi_ergodic", &overrides, &bars);
        let nan = f64::NAN;
        assert_close(&output.plots[0], &[nan, nan, 1.0 / 3.0, 13.0 / 15.0]);
        assert_close(&output.plots[1], &[nan, nan, nan, 0.6]);
        let osc = run("smi_ergodic_osc", &overrides, &bars);
        assert_close(&osc.plots[0], &[nan, nan, nan, 4.0 / 15.0]);
        assert_incremental_matches_batch("smi_ergodic", &overrides, &bars);
        assert_incremental_matches_batch("smi_ergodic_osc", &overrides, &bars);
        // Without any change the ratio divides zero by zero.
        let flat = run("smi_ergodic", &overrides, &bars_from_closes(&[1.0; 4]));
        assert!(flat.plots[0].iter().all(|value| value.is_nan()));
    }

    /// Checks Woodies CCI values, histogram colors and a flat series.
    #[test]
    fn woodies_cci_colors_the_histogram() {
        // Typical prices 1, 2, 6: mean 3, mean deviation 2, so the CCI(3)
        // is 3 / 0.03 = 100; the CCI(2) of 1, 2 is 0.5 / 0.0075 and of
        // 2, 6 is 2 / 0.03, both 200/3.
        let bars = flat_bars(&[(1.0, 1.0), (2.0, 1.0), (6.0, 1.0), (1.0, 1.0)]);
        let overrides = [("cci", 3.into()), ("turbo", 2.into())];
        let output = run("woodies_cci", &overrides, &bars);
        // Bar 3: typical prices 2, 6, 1 with mean 3 and mean deviation 2,
        // so the CCI(3) is (1 - 3) / 0.03.
        let expected = [f64::NAN, f64::NAN, 100.0, -200.0 / 3.0];
        assert_close(&output.plots[0], &expected);
        assert_close(&output.plots[2], &expected);
        assert_close(&output.plots[1][..3], &[f64::NAN, 200.0 / 3.0, 200.0 / 3.0]);
        assert_eq!(output.colors[0][2], Some(CCI_POSITIVE));
        assert_eq!(output.colors[0][3], Some(CCI_NEGATIVE));
        assert_incremental_matches_batch("woodies_cci", &overrides, &bars);
        let flat = run("woodies_cci", &overrides, &flat_bars(&[(2.0, 1.0); 4]));
        assert!(flat.plots[0].iter().all(|value| value.is_nan()));
    }
}
