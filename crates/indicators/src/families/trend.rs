// SPDX-License-Identifier: AGPL-3.0-only
//! Trend studies: directional movement, Aroon, choppiness, Ichimoku,
//! Parabolic SAR, Supertrend, VWAP and related trend measures.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/trend.rs (MIT).
//! Implementation written from the published definitions.
//!
//! Plot IDs are Joseph's own: the pinned registry identifies plots by title
//! only. Titles, colors, inputs, levels and fills follow the registry.

use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, FillSpec, Format, InputSpec, LevelSpec, Placement, PlotOffset, PlotSpec, PlotStyle,
    Rgba, Spec, choice, flag, float, int, length, level, line, offset, palette, source,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::ta::{self, NA, safe_div};
use crate::{Params, clone_checkpoint};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

/// Dark red of the Ichimoku base line.
const DARK_RED: Rgba = Rgba::rgb(0xb7, 0x1c, 0x1c);
/// Leaf green of the Ichimoku lagging span, DPO and the bullish cloud.
const LEAF: Rgba = Rgba::rgb(0x43, 0xa0, 0x47);
/// Pink of the Alligator teeth and VI-.
const PINK: Rgba = Rgba::rgb(0xe9, 0x1e, 0x63);
/// Amber of Aroon Up.
const AMBER: Rgba = Rgba::rgb(0xfb, 0x8c, 0x00);
/// Magenta of the ADX line.
const MAGENTA: Rgba = Rgba::rgb(0xf5, 0x00, 0x57);
/// Light green of Ichimoku Leading Span A.
const SPAN_A: Rgba = Rgba::rgb(0xa5, 0xd6, 0xa7);
/// Light red of Ichimoku Leading Span B.
const SPAN_B: Rgba = Rgba::rgb(0xef, 0x9a, 0x9a);
/// Cloud color while Leading Span A is at or below Leading Span B.
const CLOUD_DOWN: Rgba = Rgba::rgb(0xf4, 0x43, 0x36);
/// Green of the Alligator lips.
const LIPS: Rgba = Rgba::rgb(0x66, 0xbb, 0x6a);
/// Green of the first VWAP band pair.
const VWAP_BAND_1: Rgba = Rgba::rgb(0x4c, 0xaf, 0x50);
/// Olive of the second VWAP band pair.
const VWAP_BAND_2: Rgba = Rgba::rgb(0x80, 0x80, 0x00);
/// Teal of the third VWAP band pair.
const VWAP_BAND_3: Rgba = Rgba::rgb(0x00, 0x89, 0x7b);
/// Light blue of the Choppiness Index background.
const BAND_BLUE: Rgba = Rgba::rgb(0x21, 0x96, 0xf3);
/// Alpha of a color at 50% transparency.
const ALPHA_50: u8 = 128;
/// Alpha of a color at 90% transparency.
const ALPHA_90: u8 = 26;
/// Alpha of a color at 95% transparency.
const ALPHA_95: u8 = 13;
/// Default Ichimoku displacement, which sets the drawn shift of its spans.
const ICHIMOKU_DISPLACEMENT: i64 = 26;
/// One day in milliseconds; bars at least this wide are daily or above.
const DAY_MS: i64 = 86_400_000;

/// Returns a trend-category declaration without levels or fills.
fn trend_spec(
    id: &'static str,
    name: &'static str,
    short_name: &'static str,
    placement: Placement,
    format: Format,
    inputs: Vec<InputSpec>,
    plots: Vec<PlotSpec>,
) -> Spec {
    Spec {
        id,
        name,
        short_name,
        category: Category::Trend,
        placement,
        format,
        inputs,
        plots,
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// Returns the dashed zero line of an unbounded oscillator, gray at 50% transparency.
fn zero_line() -> LevelSpec {
    level("Zero Line", 0.0, palette::GRAY.with_alpha(ALPHA_50))
}

/// Returns `plot` drawn with `style` instead of a line.
fn styled(plot: PlotSpec, style: PlotStyle) -> PlotSpec {
    PlotSpec { style, ..plot }
}

/// Returns `plot` drawn shifted by `offset`.
fn offset_by(plot: PlotSpec, offset: PlotOffset) -> PlotSpec {
    PlotSpec { offset, ..plot }
}

/// True range that is missing on the first bar, as the plain `tr` series of
/// charting platforms is (unlike [`ta::TrueRange`], which uses high - low).
#[derive(Clone, Debug)]
struct StrictTrueRange {
    /// Previous close, or missing before the first bar.
    previous_close: f64,
}

impl StrictTrueRange {
    /// Returns a true range that has seen no bar.
    fn new() -> Self {
        Self { previous_close: NA }
    }

    /// Consumes a bar's `high`, `low` and `close` and returns its true range,
    /// or missing while the previous close is missing.
    fn update(&mut self, high: f64, low: f64, close: f64) -> f64 {
        let previous = std::mem::replace(&mut self.previous_close, close);
        if previous.is_nan() {
            NA
        } else {
            (high - low)
                .max((high - previous).abs())
                .max((low - previous).abs())
        }
    }
}

/// Carries the last non-missing value forward over missing values.
#[derive(Clone, Debug)]
struct FixNan {
    /// Last non-missing value seen, or missing.
    last: f64,
}

impl FixNan {
    /// Returns a filler that has seen no value.
    fn new() -> Self {
        Self { last: NA }
    }

    /// Consumes `value` and returns it, or the last non-missing value when missing.
    fn update(&mut self, value: f64) -> f64 {
        if !value.is_nan() {
            self.last = value;
        }
        self.last
    }
}

/// Midpoint of the rolling highest high and lowest low (a Donchian midline).
#[derive(Clone, Debug)]
struct Midline {
    /// Rolling highest high.
    highest: ta::Extreme,
    /// Rolling lowest low.
    lowest: ta::Extreme,
}

impl Midline {
    /// Returns a midline over `len` bars.
    fn new(len: usize) -> Self {
        Self {
            highest: ta::Extreme::highest(len),
            lowest: ta::Extreme::lowest(len),
        }
    }

    /// Consumes a bar's `high` and `low` and returns the midline, or missing.
    fn update(&mut self, high: f64, low: f64) -> f64 {
        (self.highest.update(high) + self.lowest.update(low)) / 2.0
    }
}

/// Wilder's directional movement system: +DI, -DI and ADX.
///
/// +DM is the up move when it exceeds the down move and is positive, else
/// zero (and symmetrically for -DM). DI is 100 times the Wilder average of
/// DM over the Wilder average true range, with missing values carried
/// forward; ADX is 100 times the Wilder average of |+DI - -DI| / (+DI + -DI),
/// dividing by one when the sum is zero. This follows the charting-platform
/// convention: the true range is missing on the first bar, so every average
/// seeds one bar later than a textbook first-bar range would.
#[derive(Clone, Debug)]
struct Directional {
    /// One-bar change of the high.
    up: ta::Change,
    /// One-bar change of the low.
    down: ta::Change,
    /// True range, missing on the first bar.
    range: StrictTrueRange,
    /// Wilder average of the true range.
    average_range: ta::Smooth,
    /// Wilder average of +DM.
    plus_average: ta::Smooth,
    /// Wilder average of -DM.
    minus_average: ta::Smooth,
    /// +DI with missing values carried forward.
    plus_fill: FixNan,
    /// -DI with missing values carried forward.
    minus_fill: FixNan,
    /// Wilder average of the directional index.
    adx: ta::Smooth,
}

impl Directional {
    /// Returns the system with DI length `di_len` and ADX smoothing `adx_len`.
    fn new(di_len: usize, adx_len: usize) -> Self {
        Self {
            up: ta::Change::new(1),
            down: ta::Change::new(1),
            range: StrictTrueRange::new(),
            average_range: ta::Smooth::rma(di_len),
            plus_average: ta::Smooth::rma(di_len),
            minus_average: ta::Smooth::rma(di_len),
            plus_fill: FixNan::new(),
            minus_fill: FixNan::new(),
            adx: ta::Smooth::rma(adx_len),
        }
    }

    /// Consumes a bar's `high`, `low` and `close` and returns (+DI, -DI, ADX).
    fn update(&mut self, high: f64, low: f64, close: f64) -> (f64, f64, f64) {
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
        let average_range = self
            .average_range
            .update(self.range.update(high, low, close));
        // Plain division as on charting platforms: a zero range gives 0/0,
        // which is missing and then carried forward.
        let plus = self
            .plus_fill
            .update(100.0 * self.plus_average.update(plus_dm) / average_range);
        let minus = self
            .minus_fill
            .update(100.0 * self.minus_average.update(minus_dm) / average_range);
        let sum = plus + minus;
        let divisor = if sum == 0.0 { 1.0 } else { sum };
        let adx = 100.0 * self.adx.update((plus - minus).abs() / divisor);
        (plus, minus, adx)
    }
}

/// ADX alone, or the full DMI with +DI and -DI.
#[derive(Clone)]
struct DirectionalStudy {
    /// The directional movement system.
    system: Directional,
    /// Emit only ADX (the `adx` built-in) instead of ADX, +DI and -DI.
    adx_only: bool,
}

impl Study for DirectionalStudy {
    /// Returns ADX, followed by +DI and -DI unless ADX alone is plotted, including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let (plus, minus, adx) = self.system.update(bar.high, bar.low, bar.close);
        if self.adx_only {
            Step::of(vec![adx])
        } else {
            Step::of(vec![adx, plus, minus])
        }
    }

    clone_checkpoint!();
}

/// Creates a study from `params` emitting ADX, alone when `adx_only`.
fn create_directional(params: &Params, adx_only: bool) -> Box<dyn Study> {
    Box::new(DirectionalStudy {
        system: Directional::new(params.len("di_length"), params.len("adx_smoothing")),
        adx_only,
    })
}

/// Creates the Average Directional Index from `params`; `context` is unused.
fn create_adx(params: &Params, _context: &Context) -> Box<dyn Study> {
    create_directional(params, true)
}

/// Creates the Directional Movement Index from `params`; `context` is unused.
fn create_dmi(params: &Params, _context: &Context) -> Box<dyn Study> {
    create_directional(params, false)
}

/// Williams Alligator: Wilder (smoothed) averages of the median price.
#[derive(Clone)]
struct Alligator {
    /// Jaw average.
    jaw: ta::Smooth,
    /// Teeth average.
    teeth: ta::Smooth,
    /// Lips average.
    lips: ta::Smooth,
}

impl Study for Alligator {
    /// Returns the jaw, teeth and lips of the median price including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let median = PriceSource::Hl2.of(bar);
        Step::of(vec![
            self.jaw.update(median),
            self.teeth.update(median),
            self.lips.update(median),
        ])
    }

    clone_checkpoint!();
}

/// Creates the Williams Alligator from `params`; `context` is unused.
fn create_alligator(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Alligator {
        jaw: ta::Smooth::rma(params.len("jaw")),
        teeth: ta::Smooth::rma(params.len("teeth")),
        lips: ta::Smooth::rma(params.len("lips")),
    })
}

/// Aroon: how recently the highest high and lowest low of the last
/// `length + 1` bars occurred, scaled to `[0, 100]`.
#[derive(Clone)]
struct Aroon {
    /// Highest high over `length + 1` bars with its distance.
    highest: ta::Extreme,
    /// Lowest low over `length + 1` bars with its distance.
    lowest: ta::Extreme,
    /// Lookback length.
    len: f64,
}

impl Study for Aroon {
    /// Returns Aroon Up and Aroon Down including `bar`; the newest extreme wins ties.
    fn update(&mut self, bar: &Bar) -> Step {
        let (_, high_back) = self.highest.update_with_offset(bar.high);
        let (_, low_back) = self.lowest.update_with_offset(bar.low);
        Step::of(vec![
            100.0 * (self.len - high_back) / self.len,
            100.0 * (self.len - low_back) / self.len,
        ])
    }

    clone_checkpoint!();
}

/// Creates Aroon from `params`; `context` is unused.
fn create_aroon(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(Aroon {
        highest: ta::Extreme::highest(len + 1),
        lowest: ta::Extreme::lowest(len + 1),
        len: len as f64,
    })
}

/// Choppiness Index: `100 * log10(sum(TR, n) / (highest(n) - lowest(n))) / log10(n)`.
#[derive(Clone)]
struct Choppiness {
    /// True range, using high - low on the first bar.
    range: ta::TrueRange,
    /// Rolling sum of the true range.
    range_sum: ta::Sum,
    /// Rolling highest high.
    highest: ta::Extreme,
    /// Rolling lowest low.
    lowest: ta::Extreme,
    /// Base-10 logarithm of the length.
    log_len: f64,
}

impl Study for Choppiness {
    /// Returns the index including `bar`, or missing on a zero range.
    fn update(&mut self, bar: &Bar) -> Step {
        let sum = self
            .range_sum
            .update(self.range.update(bar.high, bar.low, bar.close));
        let span = self.highest.update(bar.high) - self.lowest.update(bar.low);
        // Division by zero is missing, as on charting platforms; this also
        // covers length 1, where log10(1) is zero.
        Step::of(vec![
            100.0 * safe_div(safe_div(sum, span).log10(), self.log_len),
        ])
    }

    clone_checkpoint!();
}

/// Creates the Choppiness Index from `params`; `context` is unused.
fn create_chop(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(Choppiness {
        range: ta::TrueRange::default(),
        range_sum: ta::Sum::new(len),
        highest: ta::Extreme::highest(len),
        lowest: ta::Extreme::lowest(len),
        log_len: (len as f64).log10(),
    })
}

/// Detrended Price Oscillator against a simple average `period / 2 + 1` bars back.
#[derive(Clone)]
struct Detrended {
    /// Simple average of the close.
    average: ta::Sma,
    /// Close `period / 2 + 1` bars ago.
    close_back: ta::Prev,
    /// Average `period / 2 + 1` bars ago.
    average_back: ta::Prev,
    /// Compare the past close with the current average instead of the
    /// current close with the past average.
    centered: bool,
}

impl Study for Detrended {
    /// Returns the oscillator including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let average = self.average.update(bar.close);
        let close_back = self.close_back.update(bar.close);
        let average_back = self.average_back.update(average);
        Step::of(vec![if self.centered {
            close_back - average
        } else {
            bar.close - average_back
        }])
    }

    clone_checkpoint!();
}

/// Creates the Detrended Price Oscillator from `params`; `context` is unused.
fn create_dpo(params: &Params, _context: &Context) -> Box<dyn Study> {
    let period = params.len("period");
    let back = period / 2 + 1;
    Box::new(Detrended {
        average: ta::Sma::new(period),
        close_back: ta::Prev::new(back),
        average_back: ta::Prev::new(back),
        centered: params.bool("centered"),
    })
}

/// Ichimoku Cloud: conversion and base midlines, the lagging close and the
/// two leading spans. Displacement is applied when drawing, never to values.
#[derive(Clone)]
struct Ichimoku {
    /// Conversion line (Tenkan-sen) midline.
    conversion: Midline,
    /// Base line (Kijun-sen) midline.
    base: Midline,
    /// Leading Span B (Senkou Span B) midline.
    span_b: Midline,
}

impl Study for Ichimoku {
    /// Returns conversion, base, lagging span, Leading Span A and B including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let conversion = self.conversion.update(bar.high, bar.low);
        let base = self.base.update(bar.high, bar.low);
        let span_b = self.span_b.update(bar.high, bar.low);
        let span_a = (conversion + base) / 2.0;
        // The cloud is green while Leading Span A is above B and red otherwise.
        let cloud = if span_a > span_b { LEAF } else { CLOUD_DOWN };
        Step {
            values: vec![conversion, base, bar.close, span_a, span_b],
            colors: Vec::new(),
            fill_colors: vec![Some(cloud.with_alpha(ALPHA_90))],
        }
    }

    clone_checkpoint!();
}

/// Creates the Ichimoku Cloud from `params`; `context` is unused.
fn create_ichimoku(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Ichimoku {
        conversion: Midline::new(params.len("conversion")),
        base: Midline::new(params.len("base")),
        span_b: Midline::new(params.len("span_b")),
    })
}

/// Mass Index: rolling sum of the ratio of a 9-bar EMA of the high-low range
/// to a 9-bar EMA of that EMA.
#[derive(Clone)]
struct MassIndex {
    /// EMA of the range.
    single: ta::Smooth,
    /// EMA of the EMA.
    double: ta::Smooth,
    /// Rolling sum of the ratio.
    sum: ta::Sum,
}

impl Study for MassIndex {
    /// Returns the index including `bar`; a zero double EMA is missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let single = self.single.update(bar.high - bar.low);
        let double = self.double.update(single);
        Step::of(vec![self.sum.update(safe_div(single, double))])
    }

    clone_checkpoint!();
}

/// Creates the Mass Index from `params`; `context` is unused.
fn create_mass(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(MassIndex {
        single: ta::Smooth::ema(9),
        double: ta::Smooth::ema(9),
        sum: ta::Sum::new(params.len("length")),
    })
}

/// Wilder's Parabolic SAR, in the bar-by-bar form charting platforms publish
/// for their `sar` function: the trend is chosen on the second bar from the
/// close's direction and the stop never enters the prior two bars' range.
#[derive(Clone)]
struct ParabolicSar {
    /// Initial acceleration factor.
    start: f64,
    /// Acceleration step on each new extreme.
    increment: f64,
    /// Largest acceleration factor.
    maximum: f64,
    /// Current stop, or missing before the second bar.
    stop: f64,
    /// Extreme point of the current trend.
    extreme: f64,
    /// Current acceleration factor.
    acceleration: f64,
    /// Whether the stop is below price (an uptrend).
    rising: bool,
    /// Number of bars consumed.
    bars: usize,
    /// Highs of the last three bars.
    highs: ta::Window,
    /// Lows of the last three bars.
    lows: ta::Window,
    /// Previous close, or missing on the first bar.
    previous_close: f64,
}

impl ParabolicSar {
    /// Returns a SAR with acceleration `start`, step `increment` and cap `maximum`.
    fn new(start: f64, increment: f64, maximum: f64) -> Self {
        Self {
            start,
            increment,
            maximum,
            stop: NA,
            extreme: NA,
            acceleration: NA,
            rising: false,
            bars: 0,
            highs: ta::Window::new(3),
            lows: ta::Window::new(3),
            previous_close: NA,
        }
    }
}

impl Study for ParabolicSar {
    /// Returns the stop including `bar`, missing on the first bar.
    fn update(&mut self, bar: &Bar) -> Step {
        let (high, low) = (bar.high, bar.low);
        self.highs.push(high);
        self.lows.push(low);
        let index = self.bars;
        self.bars += 1;
        let previous_close = std::mem::replace(&mut self.previous_close, bar.close);
        let mut reversed = false;
        if index == 1 {
            // The first trend follows the close; the stop starts at the
            // previous bar's opposite extreme.
            self.rising = bar.close > previous_close;
            if self.rising {
                self.extreme = high;
                self.stop = self.lows.get(1);
            } else {
                self.extreme = low;
                self.stop = self.highs.get(1);
            }
            reversed = true;
            self.acceleration = self.start;
        }
        self.stop += self.acceleration * (self.extreme - self.stop);
        if self.rising && self.stop > low {
            reversed = true;
            self.rising = false;
            self.stop = high.max(self.extreme);
            self.extreme = low;
            self.acceleration = self.start;
        } else if !self.rising && self.stop < high {
            reversed = true;
            self.rising = true;
            self.stop = low.min(self.extreme);
            self.extreme = high;
            self.acceleration = self.start;
        }
        if !reversed {
            let new_extreme = if self.rising {
                high > self.extreme
            } else {
                low < self.extreme
            };
            if new_extreme {
                self.extreme = if self.rising { high } else { low };
                self.acceleration = (self.acceleration + self.increment).min(self.maximum);
            }
        }
        // `f64::min` and `max` ignore a missing operand, so the first bar's
        // missing stop stays missing and a missing older bar is skipped.
        if self.rising {
            self.stop = self.stop.min(self.lows.get(1));
            if index > 1 {
                self.stop = self.stop.min(self.lows.get(2));
            }
        } else {
            self.stop = self.stop.max(self.highs.get(1));
            if index > 1 {
                self.stop = self.stop.max(self.highs.get(2));
            }
        }
        Step::of(vec![self.stop])
    }

    clone_checkpoint!();
}

/// Creates the Parabolic SAR from `params`; `context` is unused.
fn create_psar(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(ParabolicSar::new(
        params.float("start"),
        params.float("increment"),
        params.float("maximum"),
    ))
}

/// Supertrend: ATR bands around the median price that only tighten while
/// the trend holds, flipping when the close crosses the active band.
///
/// Follows the charting-platform definition: a band's previous value is
/// read as zero while missing, the direction is down until the ATR has a
/// previous value, and nothing is plotted on the first bar.
#[derive(Clone)]
struct Supertrend {
    /// ATR multiplier.
    factor: f64,
    /// Average true range.
    atr: ta::Atr,
    /// Previous ATR, or missing.
    previous_atr: f64,
    /// Previous upper band, or missing.
    previous_upper: f64,
    /// Previous lower band, or missing.
    previous_lower: f64,
    /// Previous close, or missing.
    previous_close: f64,
    /// Previous supertrend value, or missing.
    previous_trend: f64,
    /// Whether no bar has been consumed.
    first: bool,
}

impl Study for Supertrend {
    /// Returns the up-trend line, down-trend line and body middle including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let median = (bar.high + bar.low) / 2.0;
        let atr = self.atr.update(bar.high, bar.low, bar.close);
        let previous_lower = ta::nz(self.previous_lower, 0.0);
        let previous_upper = ta::nz(self.previous_upper, 0.0);
        let previous_close = self.previous_close;
        let lower = median - self.factor * atr;
        let upper = median + self.factor * atr;
        let lower = if lower > previous_lower || previous_close < previous_lower {
            lower
        } else {
            previous_lower
        };
        let upper = if upper < previous_upper || previous_close > previous_upper {
            upper
        } else {
            previous_upper
        };
        // Comparisons with a missing value are false, as on charting platforms.
        let rising = if self.previous_atr.is_nan() {
            false
        } else if self.previous_trend == previous_upper {
            bar.close > upper
        } else {
            bar.close.partial_cmp(&lower) != Some(std::cmp::Ordering::Less)
        };
        let trend = if rising { lower } else { upper };
        self.previous_atr = atr;
        self.previous_upper = upper;
        self.previous_lower = lower;
        self.previous_close = bar.close;
        self.previous_trend = trend;
        if std::mem::replace(&mut self.first, false) {
            return Step::of(vec![NA; 3]);
        }
        let middle = (bar.open + bar.close) / 2.0;
        if rising {
            Step::of(vec![trend, NA, middle])
        } else {
            Step::of(vec![NA, trend, middle])
        }
    }

    clone_checkpoint!();
}

/// Creates the Supertrend from `params`; `context` is unused.
fn create_supertrend(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Supertrend {
        factor: params.float("factor"),
        atr: ta::Atr::new(params.len("atr_period")),
        previous_atr: NA,
        previous_upper: NA,
        previous_lower: NA,
        previous_close: NA,
        previous_trend: NA,
        first: true,
    })
}

/// TRIX: one-bar change of a triple EMA of the log close, times 10,000.
#[derive(Clone)]
struct Trix {
    /// First EMA.
    first: ta::Smooth,
    /// Second EMA.
    second: ta::Smooth,
    /// Third EMA.
    third: ta::Smooth,
    /// One-bar change of the third EMA.
    change: ta::Change,
}

impl Study for Trix {
    /// Returns TRIX including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let first = self.first.update(bar.close.ln());
        let second = self.second.update(first);
        let third = self.third.update(second);
        Step::of(vec![10_000.0 * self.change.update(third)])
    }

    clone_checkpoint!();
}

/// Creates TRIX from `params`; `context` is unused.
fn create_trix(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(Trix {
        first: ta::Smooth::ema(len),
        second: ta::Smooth::ema(len),
        third: ta::Smooth::ema(len),
        change: ta::Change::new(1),
    })
}

/// Vortex Indicator: summed upward and downward vortex movement over the
/// summed true range.
#[derive(Clone)]
struct Vortex {
    /// Previous high, or missing.
    previous_high: f64,
    /// Previous low, or missing.
    previous_low: f64,
    /// Rolling sum of |high - previous low|.
    plus: ta::Sum,
    /// Rolling sum of |low - previous high|.
    minus: ta::Sum,
    /// True range, using high - low on the first bar.
    range: ta::TrueRange,
    /// Rolling sum of the true range.
    range_sum: ta::Sum,
}

impl Study for Vortex {
    /// Returns VI+ and VI- including `bar`; a zero summed range is missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let plus = self.plus.update((bar.high - self.previous_low).abs());
        let minus = self.minus.update((bar.low - self.previous_high).abs());
        let range = self
            .range_sum
            .update(self.range.update(bar.high, bar.low, bar.close));
        self.previous_high = bar.high;
        self.previous_low = bar.low;
        Step::of(vec![safe_div(plus, range), safe_div(minus, range)])
    }

    clone_checkpoint!();
}

/// Creates the Vortex Indicator from `params`; `context` is unused.
fn create_vortex(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("period");
    Box::new(Vortex {
        previous_high: NA,
        previous_low: NA,
        plus: ta::Sum::new(len),
        minus: ta::Sum::new(len),
        range: ta::TrueRange::default(),
        range_sum: ta::Sum::new(len),
    })
}

/// Anchor periods VWAP accumulates over, in input-menu order.
const ANCHORS: &[&str] = &["Session", "Week", "Month", "Quarter", "Year"];
/// VWAP band width modes, in input-menu order.
const VWAP_MODES: &[&str] = &["Standard Deviation", "Percentage"];

/// Calendar period at whose start VWAP restarts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Anchor {
    /// The exchange calendar day on intraday charts; every bar otherwise.
    Session,
    /// The ISO week, starting Monday.
    Week,
    /// The calendar month.
    Month,
    /// The calendar quarter.
    Quarter,
    /// The calendar year.
    Year,
}

impl Anchor {
    /// Parses the anchor menu option `name`, defaulting to the session.
    fn from_name(name: &str) -> Self {
        match name {
            "Week" => Self::Week,
            "Month" => Self::Month,
            "Quarter" => Self::Quarter,
            "Year" => Self::Year,
            _ => Self::Session,
        }
    }

    /// Returns a number identifying the period containing exchange-local `date`.
    fn key(self, date: Date) -> i64 {
        let (year, month) = (i64::from(date.year()), i64::from(date.month()));
        match self {
            Self::Session => (year * 100 + month) * 100 + i64::from(date.day()),
            Self::Week => {
                let week = date.iso_week_date();
                i64::from(week.year()) * 100 + i64::from(week.week())
            }
            Self::Month => year * 12 + month,
            Self::Quarter => year * 4 + (month - 1) / 3,
            Self::Year => year,
        }
    }
}

/// Anchored volume-weighted average price with optional bands.
///
/// Bands are the volume-weighted population standard deviation of the
/// source within the period, or a percentage of VWAP, times each multiplier.
/// Period boundaries are calendar boundaries in the exchange time zone.
#[derive(Clone)]
struct Vwap {
    /// Price source averaged.
    source: PriceSource,
    /// Period at whose start the sums restart.
    anchor: Anchor,
    /// Exchange time zone for period boundaries.
    time_zone: TimeZone,
    /// Whether bars are narrower than a day (or of unknown width).
    intraday: bool,
    /// Whether every output is hidden on daily and wider bars.
    hide_daily: bool,
    /// Whether bands are a percentage of VWAP instead of standard deviations.
    percent: bool,
    /// Whether each band pair is shown, and its multiplier.
    bands: [(bool, f64); 3],
    /// Key of the current period, or `None` before the first bar.
    period: Option<i64>,
    /// Sum of price times volume in the period.
    price_volume: f64,
    /// Sum of volume in the period.
    volume: f64,
    /// Sum of squared price times volume in the period.
    square_volume: f64,
}

impl Vwap {
    /// Returns whether `bar` starts a new period, updating the current period.
    fn starts_period(&mut self, bar: &Bar) -> bool {
        if self.anchor == Anchor::Session && !self.intraday {
            self.period = Some(0);
            return true;
        }
        let key = Timestamp::from_millisecond(bar.time_ms).ok().map(|time| {
            self.anchor
                .key(time.to_zoned(self.time_zone.clone()).date())
        });
        match (self.period, key) {
            (None, _) => {
                self.period = Some(key.unwrap_or_default());
                true
            }
            (Some(current), Some(key)) if key != current => {
                self.period = Some(key);
                true
            }
            // An unrepresentable time stays in the current period.
            _ => false,
        }
    }
}

impl Study for Vwap {
    /// Returns VWAP and three band pairs including `bar`; disabled bands are missing.
    fn update(&mut self, bar: &Bar) -> Step {
        if self.starts_period(bar) {
            self.price_volume = 0.0;
            self.volume = 0.0;
            self.square_volume = 0.0;
        }
        let price = self.source.of(bar);
        // A bar without a price or volume adds nothing to the period.
        if !price.is_nan() && !bar.volume.is_nan() {
            self.price_volume += price * bar.volume;
            self.volume += bar.volume;
            self.square_volume += price * price * bar.volume;
        }
        let mut values = vec![NA; 7];
        if self.hide_daily && !self.intraday {
            return Step::of(values);
        }
        let vwap = safe_div(self.price_volume, self.volume);
        let deviation = (safe_div(self.square_volume, self.volume) - vwap * vwap)
            .max(0.0)
            .sqrt();
        values[0] = vwap;
        for (index, (shown, multiplier)) in self.bands.iter().enumerate() {
            if *shown {
                let width = if self.percent {
                    vwap * 0.01 * multiplier
                } else {
                    deviation * multiplier
                };
                values[1 + 2 * index] = vwap + width;
                values[2 + 2 * index] = vwap - width;
            }
        }
        Step::of(values)
    }

    clone_checkpoint!();
}

/// Creates VWAP from `params`, taking period boundaries and bar width from `context`.
fn create_vwap(params: &Params, context: &Context) -> Box<dyn Study> {
    Box::new(Vwap {
        source: params.source("source"),
        anchor: Anchor::from_name(params.text("anchor")),
        time_zone: context.time_zone.clone(),
        // An unknown width (zero) is treated as intraday so sessions reset daily.
        intraday: context.interval_ms < DAY_MS,
        hide_daily: params.bool("hide_daily"),
        percent: params.text("mode") == "Percentage",
        bands: [
            (params.bool("band1"), params.float("mult1")),
            (params.bool("band2"), params.float("mult2")),
            (params.bool("band3"), params.float("mult3")),
        ],
        period: None,
        price_volume: 0.0,
        volume: 0.0,
        square_volume: 0.0,
    })
}

/// Returns the inputs shared by ADX and DMI.
fn directional_inputs() -> Vec<InputSpec> {
    vec![
        int("adx_smoothing", "ADX Smoothing", 14, 1, 5000),
        int("di_length", "DI Length", 14, 1, 5000),
    ]
}

/// Returns the Ichimoku Cloud declaration.
///
/// The lagging span is drawn `1 - displacement` bars and the leading spans
/// `displacement - 1` bars from the bar that computed them.
fn ichimoku_spec() -> Spec {
    let lagging = PlotOffset::Linear {
        input: "displacement",
        factor: -1,
        add: 1,
    };
    let leading = PlotOffset::Linear {
        input: "displacement",
        factor: 1,
        add: -1,
    };
    Spec {
        fills: vec![FillSpec::Plots {
            upper: 3,
            lower: 4,
            color: LEAF.with_alpha(ALPHA_90),
        }],
        ..trend_spec(
            "ichimoku",
            "Ichimoku Cloud",
            "Ichimoku",
            Placement::Overlay,
            Format::Price,
            vec![
                int("conversion", "Conversion Line Length", 9, 1, 5000),
                int("base", "Base Line Length", 26, 1, 5000),
                int("span_b", "Leading Span B Length", 52, 1, 5000),
                int(
                    "displacement",
                    "Lagging Span",
                    ICHIMOKU_DISPLACEMENT,
                    1,
                    5000,
                ),
            ],
            vec![
                line("conversion", "Conversion Line", palette::BLUE),
                line("base", "Base Line", DARK_RED),
                offset_by(line("lagging", "Lagging Span", LEAF), lagging),
                offset_by(line("span_a", "Leading Span A", SPAN_A), leading),
                offset_by(line("span_b", "Leading Span B", SPAN_B), leading),
            ],
        )
    }
}

/// Returns the VWAP declaration.
fn vwap_spec() -> Spec {
    const SETTINGS: &str = "VWAP Settings";
    const BANDS: &str = "Bands Settings";
    let band = |id, title, color| line(id, title, color).shifted_by("offset");
    Spec {
        fills: vec![
            FillSpec::Plots {
                upper: 1,
                lower: 2,
                color: VWAP_BAND_1.with_alpha(ALPHA_95),
            },
            FillSpec::Plots {
                upper: 3,
                lower: 4,
                color: VWAP_BAND_2.with_alpha(ALPHA_95),
            },
            FillSpec::Plots {
                upper: 5,
                lower: 6,
                color: VWAP_BAND_3.with_alpha(ALPHA_95),
            },
        ],
        ..trend_spec(
            "vwap",
            "VWAP",
            "VWAP",
            Placement::Overlay,
            Format::Price,
            vec![
                flag("hide_daily", "Hide VWAP on 1D or Above", true).in_group(SETTINGS),
                choice("anchor", "Anchor Period", "Session", ANCHORS).in_group(SETTINGS),
                source("hlc3").in_group(SETTINGS),
                offset().in_group(SETTINGS),
                choice(
                    "mode",
                    "Bands Calculation Mode",
                    "Standard Deviation",
                    VWAP_MODES,
                )
                .in_group(BANDS),
                flag("band1", "Bands Multiplier #1", true).in_group(BANDS),
                float("mult1", "Multiplier #1", 1.0, 0.0, 100.0, 0.5).in_group(BANDS),
                flag("band2", "Bands Multiplier #2", false).in_group(BANDS),
                float("mult2", "Multiplier #2", 2.0, 0.0, 100.0, 0.5).in_group(BANDS),
                flag("band3", "Bands Multiplier #3", false).in_group(BANDS),
                float("mult3", "Multiplier #3", 3.0, 0.0, 100.0, 0.5).in_group(BANDS),
            ],
            vec![
                band("vwap", "VWAP", palette::BLUE),
                band("upper1", "Upper Band #1", VWAP_BAND_1),
                band("lower1", "Lower Band #1", VWAP_BAND_1),
                band("upper2", "Upper Band #2", VWAP_BAND_2),
                band("lower2", "Lower Band #2", VWAP_BAND_2),
                band("upper3", "Upper Band #3", VWAP_BAND_3),
                band("lower3", "Lower Band #3", VWAP_BAND_3),
            ],
        )
    }
}

/// Returns the built-ins of this family.
pub(crate) fn builtins() -> Vec<Builtin> {
    let fixed = |precision| Format::Fixed { precision };
    vec![
        Builtin {
            spec: trend_spec(
                "adx",
                "Average Directional Index",
                "ADX",
                Placement::Pane,
                fixed(2),
                directional_inputs(),
                vec![line("adx", "ADX", MAGENTA)],
            ),
            create: create_adx,
        },
        Builtin {
            spec: trend_spec(
                "alligator",
                "Williams Alligator",
                "Alligator",
                Placement::Overlay,
                Format::Price,
                vec![
                    int("jaw", "Jaw Length", 13, 1, 5000),
                    int("teeth", "Teeth Length", 8, 1, 5000),
                    int("lips", "Lips Length", 5, 1, 5000),
                    int("jaw_offset", "Jaw Offset", 8, -500, 500),
                    int("teeth_offset", "Teeth Offset", 5, -500, 500),
                    int("lips_offset", "Lips Offset", 3, -500, 500),
                ],
                vec![
                    line("jaw", "Jaw", palette::BLUE).shifted_by("jaw_offset"),
                    line("teeth", "Teeth", PINK).shifted_by("teeth_offset"),
                    line("lips", "Lips", LIPS).shifted_by("lips_offset"),
                ],
            ),
            create: create_alligator,
        },
        Builtin {
            spec: trend_spec(
                "aroon",
                "Aroon",
                "Aroon",
                Placement::Pane,
                fixed(2),
                vec![length(14)],
                vec![
                    line("up", "Aroon Up", AMBER),
                    line("down", "Aroon Down", palette::BLUE),
                ],
            ),
            create: create_aroon,
        },
        Builtin {
            spec: Spec {
                levels: vec![
                    level("Upper Band", 61.8, palette::GRAY),
                    level("Lower Band", 38.2, palette::GRAY),
                ],
                fills: vec![FillSpec::Levels {
                    upper: 0,
                    lower: 1,
                    color: BAND_BLUE.with_alpha(ALPHA_90),
                }],
                ..trend_spec(
                    "chop",
                    "Choppiness Index",
                    "CHOP",
                    Placement::Pane,
                    fixed(2),
                    vec![length(14), offset()],
                    vec![line("chop", "CHOP", palette::BLUE).shifted_by("offset")],
                )
            },
            create: create_chop,
        },
        Builtin {
            spec: trend_spec(
                "dmi",
                "Directional Movement Index",
                "DMI",
                Placement::Pane,
                fixed(2),
                directional_inputs(),
                vec![
                    line("adx", "ADX", MAGENTA),
                    line("plus_di", "+DI", palette::BLUE),
                    line("minus_di", "-DI", palette::ORANGE),
                ],
            ),
            create: create_dmi,
        },
        Builtin {
            spec: Spec {
                levels: vec![zero_line()],
                ..trend_spec(
                    "dpo",
                    "Detrended Price Oscillator",
                    "DPO",
                    Placement::Pane,
                    Format::Price,
                    vec![
                        int("period", "Length", 21, 1, 5000),
                        flag("centered", "Centered", false),
                    ],
                    vec![line("dpo", "Detrended Price Oscillator", LEAF)],
                )
            },
            create: create_dpo,
        },
        Builtin {
            spec: ichimoku_spec(),
            create: create_ichimoku,
        },
        Builtin {
            spec: trend_spec(
                "mass",
                "Mass Index",
                "Mass Index",
                Placement::Pane,
                fixed(4),
                vec![length(10)],
                vec![line("mass", "Mass Index", palette::BLUE)],
            ),
            create: create_mass,
        },
        Builtin {
            spec: trend_spec(
                "psar",
                "Parabolic SAR",
                "SAR",
                Placement::Overlay,
                Format::Price,
                vec![
                    float("start", "Start", 0.02, 0.0, 10.0, 0.01),
                    float("increment", "Increment", 0.02, 0.0, 10.0, 0.01),
                    float("maximum", "Max value", 0.2, 0.0, 10.0, 0.01),
                ],
                vec![styled(
                    line("sar", "ParabolicSAR", palette::BLUE),
                    PlotStyle::Circles,
                )],
            ),
            create: create_psar,
        },
        Builtin {
            spec: Spec {
                fills: vec![
                    FillSpec::Plots {
                        upper: 2,
                        lower: 0,
                        color: palette::GREEN.with_alpha(ALPHA_90),
                    },
                    FillSpec::Plots {
                        upper: 2,
                        lower: 1,
                        color: palette::RED.with_alpha(ALPHA_90),
                    },
                ],
                ..trend_spec(
                    "supertrend",
                    "Supertrend",
                    "Supertrend",
                    Placement::Overlay,
                    Format::Price,
                    vec![
                        int("atr_period", "ATR Length", 10, 1, 5000),
                        float("factor", "Factor", 3.0, 0.01, 100.0, 0.01),
                    ],
                    vec![
                        line("up_trend", "Up Trend", palette::GREEN),
                        line("down_trend", "Down Trend", palette::RED),
                        line("body_middle", "Body Middle", palette::GRAY).hidden(),
                    ],
                )
            },
            create: create_supertrend,
        },
        Builtin {
            spec: Spec {
                levels: vec![zero_line()],
                ..trend_spec(
                    "trix",
                    "TRIX",
                    "TRIX",
                    Placement::Pane,
                    fixed(4),
                    vec![length(18)],
                    vec![line("trix", "TRIX", palette::RED)],
                )
            },
            create: create_trix,
        },
        Builtin {
            spec: trend_spec(
                "vortex",
                "Vortex Indicator",
                "VI",
                Placement::Pane,
                fixed(4),
                vec![int("period", "Length", 14, 2, 5000)],
                vec![
                    line("vi_plus", "VI +", palette::BLUE),
                    line("vi_minus", "VI -", PINK),
                ],
            ),
            create: create_vortex,
        },
        Builtin {
            spec: vwap_spec(),
            create: create_vwap,
        },
    ]
}

#[cfg(test)]
mod tests {
    use crate::bar::Bar;
    use crate::families::testing::{
        MINUTE_MS, assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };
    use crate::params::Value;
    use crate::study::{Context, Output, run_batch};
    use jiff::tz::TimeZone;

    /// The missing value, shortened for expected series.
    const N: f64 = f64::NAN;
    /// 2024-01-01 00:00 UTC, a Monday, in epoch milliseconds.
    const START_MS: i64 = 1_704_067_200_000;

    /// Returns one-minute bars from `START_MS` for each `(high, low, close)`
    /// row, opening at the previous close, with volume 100.
    fn bars(rows: &[(f64, f64, f64)]) -> Vec<Bar> {
        let mut previous = rows.first().map_or(0.0, |row| row.2);
        rows.iter()
            .enumerate()
            .map(|(index, &(high, low, close))| {
                let open = std::mem::replace(&mut previous, close);
                Bar::new(
                    START_MS + index as i64 * MINUTE_MS,
                    open,
                    high,
                    low,
                    close,
                    100.0,
                )
            })
            .collect()
    }

    /// Returns `count` bars whose open, high, low and close are all `price`.
    fn flat(count: usize, price: f64) -> Vec<Bar> {
        bars(&vec![(price, price, price); count])
    }

    /// Runs built-in `id` over `bars` with `overrides` in `context`.
    fn run_in(id: &str, overrides: &[(&str, Value)], context: &Context, bars: &[Bar]) -> Output {
        let builtin = crate::by_id(id).expect("registered built-in");
        run_batch(builtin, overrides, context, bars).expect("valid test overrides")
    }

    /// Returns a sample of moving bars used for incremental checks.
    fn sample() -> Vec<Bar> {
        let closes: Vec<f64> = (0..80)
            .map(|index| {
                let x = f64::from(index);
                100.0 + (x * 0.3).sin() * 5.0 + x * 0.1
            })
            .collect();
        bars_from_closes(&closes)
    }

    /// Checks that this module registers exactly its thirteen IDs.
    #[test]
    fn registers_exactly_the_trend_family() {
        let mut ids: Vec<_> = super::builtins()
            .iter()
            .map(|builtin| builtin.spec.id)
            .collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            [
                "adx",
                "alligator",
                "aroon",
                "chop",
                "dmi",
                "dpo",
                "ichimoku",
                "mass",
                "psar",
                "supertrend",
                "trix",
                "vortex",
                "vwap"
            ]
        );
        for builtin in super::builtins() {
            for fill in &builtin.spec.fills {
                let (upper, lower, count) = match fill {
                    crate::FillSpec::Plots { upper, lower, .. } => {
                        (*upper, *lower, builtin.spec.plots.len())
                    }
                    crate::FillSpec::Levels { upper, lower, .. } => {
                        (*upper, *lower, builtin.spec.levels.len())
                    }
                };
                assert!(upper < count && lower < count, "{}", builtin.spec.id);
            }
        }
    }

    /// Returns the bars of the DMI golden test.
    fn directional_bars() -> Vec<Bar> {
        bars(&[
            (10.0, 8.0, 9.0),
            (12.0, 9.0, 11.0),
            (13.0, 10.0, 12.0),
            (12.0, 8.0, 9.0),
            (11.0, 7.0, 8.0),
        ])
    }

    /// Checks DMI and ADX against hand-computed Wilder averages.
    #[test]
    fn dmi_matches_hand_computed_values() {
        // +DM: -, 2, 1, 0, 0; -DM: -, 0, 0, 2, 1; TR: -, 3, 3, 4, 4.
        // Wilder length 2 seeds on bar 2: ATR 3, 3.5, 3.75; +DM avg 1.5,
        // 0.75, 0.375; -DM avg 0, 1, 1. +DI 50, 150/7, 10; -DI 0, 200/7, 80/3.
        // DX ratio 1, 1/7, 5/11; ADX length 2 seeds on bar 3 at 4/7, then
        // (5/11 + 4/7) / 2 = 79/154.
        let overrides = [("di_length", 2.into()), ("adx_smoothing", 2.into())];
        let output = run("dmi", &overrides, &directional_bars());
        assert_close(&output.plots[0], &[N, N, N, 400.0 / 7.0, 7900.0 / 154.0]);
        assert_close(&output.plots[1], &[N, N, 50.0, 150.0 / 7.0, 10.0]);
        assert_close(&output.plots[2], &[N, N, 0.0, 200.0 / 7.0, 80.0 / 3.0]);
        let adx = run("adx", &overrides, &directional_bars());
        assert_eq!(adx.plots.len(), 1);
        assert_close(&adx.plots[0], &output.plots[0]);
    }

    /// Checks DMI and ADX warmup, the flat case and incremental evaluation.
    #[test]
    fn dmi_warms_up_and_handles_flat_series() {
        let output = run("dmi", &[], &sample());
        // DI seeds after 14 true ranges (bar 14), ADX 13 bars later.
        assert!(output.plots[1][13].is_nan() && !output.plots[1][14].is_nan());
        assert!(output.plots[0][26].is_nan() && !output.plots[0][27].is_nan());
        // A zero true range gives 0/0 for DI, with nothing to carry forward.
        let flat = run("dmi", &[("di_length", 2.into())], &flat(6, 5.0));
        assert!(flat.plots.iter().flatten().all(|value| value.is_nan()));
        assert_incremental_matches_batch("dmi", &[], &sample());
        assert_incremental_matches_batch("adx", &[], &sample());
    }

    /// Checks the Alligator's smoothed averages of the median price.
    #[test]
    fn alligator_smooths_the_median_price() {
        // Median prices are 1, 1.5, 2.5, 3.5. Jaw (3): 5/3, then
        // 3.5/3 + (2/3)(5/3) = 41/18. Teeth (2): 1.25, 1.875, 2.6875.
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 4.0]);
        let overrides = [("jaw", 3.into()), ("teeth", 2.into()), ("lips", 1.into())];
        let output = run("alligator", &overrides, &bars);
        assert_close(&output.plots[0], &[N, N, 5.0 / 3.0, 41.0 / 18.0]);
        assert_close(&output.plots[1], &[N, 1.25, 1.875, 2.6875]);
        assert_close(&output.plots[2], &[1.0, 1.5, 2.5, 3.5]);
        let flat = run("alligator", &[], &flat(20, 7.0));
        assert!(flat.plots[0][11].is_nan());
        assert_close(&flat.plots[0][12..], &[7.0; 8]);
        assert_incremental_matches_batch("alligator", &[], &sample());
    }

    /// Checks Aroon's bars-since-extreme scaling, warmup and ties.
    #[test]
    fn aroon_measures_bars_since_extremes() {
        // Highs 6, 6, 5, 5, 7 and lows 4, 2, 2, 1, 1 over windows of three:
        // the high is 1, 2, 0 bars back and the low 0, 0, 0 bars back.
        let bars = bars_from_closes(&[5.0, 3.0, 4.0, 2.0, 6.0]);
        let output = run("aroon", &[("length", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, N, 50.0, 0.0, 100.0]);
        assert_close(&output.plots[1], &[N, N, 100.0, 100.0, 100.0]);
        // On a flat series the newest bar wins every tie.
        let flat = run("aroon", &[("length", 3.into())], &flat(5, 2.0));
        assert_close(&flat.plots[0], &[N, N, N, 100.0, 100.0]);
        assert_incremental_matches_batch("aroon", &[], &sample());
    }

    /// Checks the Choppiness Index against hand-computed logarithms.
    #[test]
    fn chop_compares_path_to_range() {
        // True ranges 2, 4, 3, 4, 6; two-bar sums 6, 7, 7, 10 over ranges
        // 4, 4, 4, 6; log10(ratio) / log10(2) is log2(ratio).
        let bars = bars_from_closes(&[5.0, 3.0, 4.0, 2.0, 6.0]);
        let output = run("chop", &[("length", 2.into())], &bars);
        assert_close(
            &output.plots[0],
            &[
                N,
                100.0 * 1.5_f64.log2(),
                100.0 * 1.75_f64.log2(),
                100.0 * 1.75_f64.log2(),
                100.0 * (10.0_f64 / 6.0).log2(),
            ],
        );
        let flat = run("chop", &[], &flat(20, 3.0));
        assert!(flat.plots[0].iter().all(|value| value.is_nan()));
        let one = run("chop", &[("length", 1.into())], &bars);
        assert!(one.plots[0].iter().all(|value| value.is_nan()));
        assert_incremental_matches_batch("chop", &[], &sample());
    }

    /// Checks both DPO modes against a hand-computed simple average.
    #[test]
    fn dpo_detrends_against_a_displaced_average() {
        // Period 3 looks back 3 / 2 + 1 = 2 bars; SMA 7/3, 13/3, 22/3.
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 7.0, 11.0]);
        let output = run("dpo", &[("period", 3.into())], &bars);
        assert_close(&output.plots[0], &[N, N, N, N, 11.0 - 7.0 / 3.0]);
        let centered = run(
            "dpo",
            &[("period", 3.into()), ("centered", true.into())],
            &bars,
        );
        assert_close(
            &centered.plots[0],
            &[N, N, 1.0 - 7.0 / 3.0, 2.0 - 13.0 / 3.0, 4.0 - 22.0 / 3.0],
        );
        let flat = run("dpo", &[], &flat(40, 9.0));
        assert!(flat.plots[0][30].is_nan());
        assert_close(&flat.plots[0][31..], &[0.0; 9]);
        assert_incremental_matches_batch("dpo", &[("centered", true.into())], &sample());
        assert_incremental_matches_batch("dpo", &[], &sample());
    }

    /// Checks Ichimoku's midlines, spans and their drawn displacement.
    #[test]
    fn ichimoku_computes_midlines_and_spans() {
        // Highs 6, 6, 5, 5, 7 and lows 4, 2, 2, 1, 1.
        let bars = bars_from_closes(&[5.0, 3.0, 4.0, 2.0, 6.0]);
        let overrides = [
            ("conversion", 2.into()),
            ("base", 3.into()),
            ("span_b", 4.into()),
        ];
        let output = run("ichimoku", &overrides, &bars);
        assert_close(&output.plots[0], &[N, 4.0, 4.0, 3.0, 4.0]);
        assert_close(&output.plots[1], &[N, N, 4.0, 3.5, 4.0]);
        assert_close(&output.plots[2], &[5.0, 3.0, 4.0, 2.0, 6.0]);
        assert_close(&output.plots[3], &[N, N, 4.0, 3.25, 4.0]);
        assert_close(&output.plots[4], &[N, N, N, 3.5, 4.0]);
        let spec = &crate::by_id("ichimoku").expect("registered").spec;
        let params = crate::Params::resolve(spec, &[("displacement", 10.into())]).unwrap();
        assert_eq!(spec.plots[2].offset.resolve(&params), -9);
        assert_eq!(spec.plots[3].offset.resolve(&params), 9);
        let defaults = crate::Params::resolve(spec, &[]).unwrap();
        assert_eq!(spec.plots[4].offset.resolve(&defaults), 25);
        // The cloud is green over rising spans and red once Span A drops below B.
        assert_eq!(output.fill_colors[0].len(), 5);
        assert!(output.fill_colors[0].iter().all(Option::is_some));
        let flat = run("ichimoku", &[], &flat(60, 4.0));
        assert!(flat.plots[4][50].is_nan());
        assert!(flat.plots.iter().all(|plot| plot[51] == 4.0));
        assert_incremental_matches_batch("ichimoku", &[], &sample());
    }

    /// Checks the Mass Index against hand-computed nine-bar EMAs.
    #[test]
    fn mass_index_sums_the_ema_ratio() {
        // Seventeen bars of range 2 seed both EMAs at 2 (ratio 1 on bar 16).
        // Range 12 then gives EMA 4 and double EMA 2.4 (ratio 5/3); range 2
        // gives 3.6 and 2.64 (ratio 15/11). Alpha is 2 / (9 + 1) = 0.2.
        let mut rows = vec![(11.0, 9.0, 10.0); 17];
        rows.push((16.0, 4.0, 10.0));
        rows.push((11.0, 9.0, 10.0));
        let output = run("mass", &[("length", 2.into())], &bars(&rows));
        assert!(output.plots[0][..17].iter().all(|value| value.is_nan()));
        assert_close(&output.plots[0][17..], &[8.0 / 3.0, 100.0 / 33.0]);
        // A zero range makes both EMAs zero, and 0/0 is missing.
        let flat = run("mass", &[("length", 1.into())], &flat(20, 5.0));
        assert!(flat.plots[0].iter().all(|value| value.is_nan()));
        assert_incremental_matches_batch("mass", &[], &sample());
    }

    /// Checks the Parabolic SAR through an uptrend and a reversal.
    #[test]
    fn psar_follows_and_reverses() {
        // Bar 1 starts an uptrend at the prior low 9 (9.04 capped by low 9).
        // Bar 2: 9.04, capped at 9; new high 12 raises acceleration to 0.04.
        // Bar 3: 9 + 0.04 * (12 - 9) = 9.12; new high 13, acceleration 0.06.
        // Bar 4: 9.12 + 0.06 * (13 - 9.12) = 9.3528 > low 8.5 reverses to 13.
        let bars = bars(&[
            (10.0, 9.0, 9.5),
            (11.0, 10.0, 10.5),
            (12.0, 11.0, 11.5),
            (13.0, 12.0, 12.5),
            (11.0, 8.5, 9.0),
        ]);
        let output = run("psar", &[], &bars);
        assert_close(&output.plots[0], &[N, 9.0, 9.0, 9.12, 13.0]);
        // A flat series starts a downtrend whose stop sits on the price.
        let flat = run("psar", &[], &flat(4, 5.0));
        assert_close(&flat.plots[0], &[N, 5.0, 5.0, 5.0]);
        assert_incremental_matches_batch("psar", &[], &sample());
    }

    /// Checks the Supertrend's band ratchet and flips with a one-bar ATR.
    #[test]
    fn supertrend_ratchets_and_flips() {
        // ATR(1) is the true range: 2, 2, 3.5, 2.5, 4.5; bands are hl2 -/+ ATR.
        // Bar 1: lower 9, upper 13, close below upper: down at 13.
        // Bar 2: lower 10, upper held at 13, close 14.5 breaks out: up at 10.
        // Bar 3: lower 10.5. Bar 4: lower held at 10.5, close 9 breaks: down
        // at upper 14.
        let bars = bars(&[
            (11.0, 9.0, 10.0),
            (12.0, 10.0, 11.5),
            (15.0, 12.0, 14.5),
            (14.0, 12.0, 12.5),
            (11.0, 8.0, 9.0),
        ]);
        let overrides = [("atr_period", 1.into()), ("factor", 1.into())];
        let output = run("supertrend", &overrides, &bars);
        assert_close(&output.plots[0], &[N, N, 10.0, 10.5, N]);
        assert_close(&output.plots[1], &[N, 13.0, N, N, 14.0]);
        assert_close(&output.plots[2], &[N, 10.75, 13.0, 13.5, 10.75]);
        let warm = run("supertrend", &[("atr_period", 3.into())], &bars);
        assert_close(&warm.plots[1][..2], &[N, N]);
        assert!(!warm.plots[1][2].is_nan());
        let flat = run("supertrend", &[("atr_period", 1.into())], &flat(4, 5.0));
        assert_close(&flat.plots[0], &[N; 4]);
        assert_close(&flat.plots[1], &[N, 5.0, 5.0, 5.0]);
        assert_incremental_matches_batch("supertrend", &[], &sample());
    }

    /// Checks TRIX on log closes and its triple-EMA warmup.
    #[test]
    fn trix_differences_the_triple_ema_of_log_close() {
        // With length 1 every EMA is the identity: 10000 * ln 2 per doubling.
        let doubling = bars_from_closes(&[2.0, 4.0, 8.0]);
        let output = run("trix", &[("length", 1.into())], &doubling);
        let step = 10_000.0 * 2.0_f64.ln();
        assert_close(&output.plots[0], &[N, step, step]);
        // Length 2 seeds the EMAs on bars 1, 2 and 3; the change starts on bar 4.
        let warm = run("trix", &[("length", 2.into())], &sample());
        assert!(warm.plots[0][3].is_nan() && !warm.plots[0][4].is_nan());
        let flat = run("trix", &[], &flat(60, 3.0));
        assert_close(&flat.plots[0][52..], &[0.0; 8]);
        assert_incremental_matches_batch("trix", &[], &sample());
    }

    /// Checks the Vortex Indicator against hand-computed sums.
    #[test]
    fn vortex_compares_movement_to_range() {
        // VM+ 2, 3, 3, 6; VM- 4, 4, 4, 4; TR 2, 4, 3, 4, 6; two-bar sums.
        let bars = bars_from_closes(&[5.0, 3.0, 4.0, 2.0, 6.0]);
        let output = run("vortex", &[("period", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, N, 5.0 / 7.0, 6.0 / 7.0, 0.9]);
        assert_close(&output.plots[1], &[N, N, 8.0 / 7.0, 8.0 / 7.0, 0.8]);
        let flat = run("vortex", &[], &flat(20, 5.0));
        assert!(flat.plots.iter().flatten().all(|value| value.is_nan()));
        assert_incremental_matches_batch("vortex", &[], &sample());
    }

    /// Returns epoch milliseconds of `hour`:00 UTC on `year`-`month`-`day`.
    fn utc_ms(year: i16, month: i8, day: i8, hour: i8) -> i64 {
        jiff::civil::date(year, month, day)
            .at(hour, 0, 0, 0)
            .to_zoned(TimeZone::UTC)
            .expect("valid test date")
            .timestamp()
            .as_millisecond()
    }

    /// Returns a bar at `time_ms` whose prices are all `price`, with `volume`.
    fn priced(time_ms: i64, price: f64, volume: f64) -> Bar {
        Bar::new(time_ms, price, price, price, price, volume)
    }

    /// Returns an hourly context in `time_zone`.
    fn hourly(time_zone: TimeZone) -> Context {
        Context {
            interval_ms: 3_600_000,
            time_zone,
        }
    }

    /// Checks VWAP and its deviation and percentage bands.
    #[test]
    fn vwap_weights_by_volume_with_bands() {
        // Prices 10 (volume 1) and 12 (volume 3): VWAP 46/4 = 11.5,
        // E[p^2] = 532/4 = 133, variance 133 - 132.25 = 0.75.
        let bars = [
            priced(START_MS, 10.0, 1.0),
            priced(START_MS + MINUTE_MS, 12.0, 3.0),
        ];
        let deviation = 0.75_f64.sqrt();
        let output = run("vwap", &[("band2", true.into())], &bars);
        assert_close(&output.plots[0], &[10.0, 11.5]);
        assert_close(&output.plots[1], &[10.0, 11.5 + deviation]);
        assert_close(&output.plots[2], &[10.0, 11.5 - deviation]);
        assert_close(&output.plots[3], &[10.0, 11.5 + 2.0 * deviation]);
        assert_close(&output.plots[4], &[10.0, 11.5 - 2.0 * deviation]);
        assert_close(&output.plots[5], &[N, N]);
        let percent = run("vwap", &[("mode", "Percentage".into())], &bars);
        assert_close(&percent.plots[1], &[10.1, 11.615]);
        assert_close(&percent.plots[2], &[9.9, 11.385]);
        assert_incremental_matches_batch("vwap", &[("band3", true.into())], &sample());
    }

    /// Checks VWAP's missing and zero volume handling.
    #[test]
    fn vwap_skips_bars_without_volume() {
        let bars = [
            priced(START_MS, 10.0, 0.0),
            priced(START_MS + MINUTE_MS, 20.0, 2.0),
            priced(START_MS + 2 * MINUTE_MS, 40.0, f64::NAN),
        ];
        let output = run("vwap", &[], &bars);
        assert_close(&output.plots[0], &[N, 20.0, 20.0]);
        assert_close(&output.plots[1], &[N, 20.0, 20.0]);
    }

    /// Checks that each anchor restarts VWAP exactly at its calendar boundary.
    #[test]
    fn vwap_restarts_at_anchor_boundaries() {
        // Two bars priced 10 and 20 with equal volume give 15 within one
        // period and 20 after a restart.
        let cases = [
            (
                "Session",
                utc_ms(2024, 1, 1, 1),
                utc_ms(2024, 1, 1, 23),
                false,
            ),
            (
                "Session",
                utc_ms(2024, 1, 1, 23),
                utc_ms(2024, 1, 2, 0),
                true,
            ),
            ("Week", utc_ms(2024, 1, 1, 0), utc_ms(2024, 1, 7, 23), false),
            ("Week", utc_ms(2024, 1, 7, 23), utc_ms(2024, 1, 8, 0), true),
            (
                "Month",
                utc_ms(2024, 2, 1, 0),
                utc_ms(2024, 2, 29, 0),
                false,
            ),
            ("Month", utc_ms(2024, 1, 31, 0), utc_ms(2024, 2, 1, 0), true),
            (
                "Quarter",
                utc_ms(2024, 1, 1, 0),
                utc_ms(2024, 3, 31, 0),
                false,
            ),
            (
                "Quarter",
                utc_ms(2024, 3, 31, 0),
                utc_ms(2024, 4, 1, 0),
                true,
            ),
            (
                "Year",
                utc_ms(2024, 1, 1, 0),
                utc_ms(2024, 12, 31, 0),
                false,
            ),
            ("Year", utc_ms(2024, 12, 31, 0), utc_ms(2025, 1, 1, 0), true),
        ];
        for (anchor, first, second, restarts) in cases {
            let bars = [priced(first, 10.0, 1.0), priced(second, 20.0, 1.0)];
            let output = run_in(
                "vwap",
                &[("anchor", anchor.into())],
                &hourly(TimeZone::UTC),
                &bars,
            );
            let expected = if restarts { 20.0 } else { 15.0 };
            assert_close(&output.plots[0], &[10.0, expected]);
        }
    }

    /// Checks that sessions follow the exchange time zone.
    #[test]
    fn vwap_sessions_follow_the_exchange_time_zone() {
        // 23:00 and 01:00 UTC straddle UTC midnight but are 18:00 and 20:00
        // of the same day at UTC-5.
        let bars = [
            priced(utc_ms(2024, 1, 1, 23), 10.0, 1.0),
            priced(utc_ms(2024, 1, 2, 1), 20.0, 1.0),
        ];
        let utc = run_in("vwap", &[], &hourly(TimeZone::UTC), &bars);
        assert_close(&utc.plots[0], &[10.0, 20.0]);
        let eastern = TimeZone::fixed(jiff::tz::offset(-5));
        let local = run_in("vwap", &[], &hourly(eastern), &bars);
        assert_close(&local.plots[0], &[10.0, 15.0]);
    }

    /// Checks VWAP on daily bars: hidden by default, else restarted every bar.
    #[test]
    fn vwap_on_daily_bars() {
        let daily = Context {
            interval_ms: 86_400_000,
            time_zone: TimeZone::UTC,
        };
        let bars = [
            priced(utc_ms(2024, 1, 1, 0), 10.0, 1.0),
            priced(utc_ms(2024, 1, 2, 0), 20.0, 1.0),
        ];
        let hidden = run_in("vwap", &[], &daily, &bars);
        assert!(hidden.plots.iter().flatten().all(|value| value.is_nan()));
        let shown = run_in("vwap", &[("hide_daily", false.into())], &daily, &bars);
        assert_close(&shown.plots[0], &[10.0, 20.0]);
        let monthly = run_in(
            "vwap",
            &[("hide_daily", false.into()), ("anchor", "Month".into())],
            &daily,
            &bars,
        );
        assert_close(&monthly.plots[0], &[10.0, 15.0]);
    }
}
