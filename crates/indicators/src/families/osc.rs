// SPDX-License-Identifier: AGPL-3.0-only
//! Oscillators and volatility measures drawn in their own pane.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/osc.rs (MIT).
//! Implementation written from the published definitions.
//!
//! Every study here follows the charting-platform conventions documented in
//! [`crate::ta`]: missing values propagate, window functions stay missing
//! until full, exponential smoothers are seeded with a simple average, and
//! dividing by zero gives a missing value.

use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, FillSpec, Format, InputSpec, LevelSpec, LineStyle, Placement, PlotSpec, PlotStyle,
    Rgba, Spec, choice, flag, int, length, level, line, palette, source,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::ta::{self, NA, safe_div};
use crate::{Params, clone_checkpoint};

/// Moving-average options of the RSI's smoothing line.
const RSI_MA: &[&str] = &["None", "SMA", "EMA", "SMMA (RMA)", "WMA", "VWMA"];

/// Moving-average options of the MACD's oscillator and signal lines.
const OSC_MA: &[&str] = &["EMA", "SMA"];

/// Smoothing options of the average true range.
const ATR_MA: &[&str] = &["RMA", "SMA", "EMA", "WMA"];

/// Color of the dashed outer levels of a bounded oscillator.
const LEVEL: Rgba = palette::GRAY;

/// Half-transparent color of middle and zero levels.
const MID: Rgba = palette::GRAY.with_alpha(128);

/// Translucent purple fill between the outer RSI and %R levels.
const PURPLE_BAND: Rgba = palette::PURPLE.with_alpha(26);

/// Translucent light-blue fill between the outer stochastic and CCI levels.
const BLUE_BAND: Rgba = Rgba::rgb(0x21, 0x96, 0xf3).with_alpha(26);

/// Yellow of the RSI-based moving average.
const YELLOW: Rgba = Rgba::rgb(0xe2, 0xcc, 0x00);

/// Pink of signal lines and Fisher levels.
const PINK: Rgba = Rgba::rgb(0xe9, 0x1e, 0x63);

/// Dark red of the average true range.
const DARK_RED: Rgba = Rgba::rgb(0xb7, 0x1c, 0x1c);

/// MACD histogram color while positive and rising.
const GROW_ABOVE: Rgba = Rgba::rgb(0x26, 0xa6, 0x9a);

/// MACD histogram color while positive and not rising.
const FALL_ABOVE: Rgba = Rgba::rgb(0xb2, 0xdf, 0xdb);

/// MACD histogram color while negative and rising.
const GROW_BELOW: Rgba = Rgba::rgb(0xff, 0xcd, 0xd2);

/// MACD histogram color while negative and not rising.
const FALL_BELOW: Rgba = Rgba::rgb(0xff, 0x52, 0x52);

/// One day in milliseconds, the longest bar width annualized per bar.
const DAY_MS: i64 = 86_400_000;

// ------------------------------------------------------------ declaration helpers

/// Returns a two-decimal pane declaration `id` named `name` and `short_name`
/// in `category` with `inputs` and `plots`, and no levels or fills.
fn pane(
    id: &'static str,
    name: &'static str,
    short_name: &'static str,
    category: Category,
    inputs: Vec<InputSpec>,
    plots: Vec<PlotSpec>,
) -> Spec {
    Spec {
        id,
        name,
        short_name,
        category,
        placement: Placement::Pane,
        format: Format::Fixed { precision: 2 },
        inputs,
        plots,
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// Returns `spec` with dashed `upper`, `middle` and `lower` levels and `fill`
/// between the outer two, as bounded oscillators draw them.
fn with_bands(mut spec: Spec, upper: f64, middle: f64, lower: f64, fill: Rgba) -> Spec {
    spec.levels = vec![
        level("Upper Band", upper, LEVEL),
        level("Middle Band", middle, MID),
        level("Lower Band", lower, LEVEL),
    ];
    spec.fills = vec![FillSpec::Levels {
        upper: 0,
        lower: 2,
        color: fill,
    }];
    spec
}

/// Returns `spec` with a half-transparent dashed zero line.
fn with_zero(mut spec: Spec) -> Spec {
    spec.levels = vec![level("Zero Line", 0.0, MID)];
    spec
}

/// Returns `spec` formatted as `format`.
fn formatted(mut spec: Spec, format: Format) -> Spec {
    spec.format = format;
    spec
}

/// Returns a column plot `id` titled `title` in `color`.
fn columns(id: &'static str, title: &'static str, color: Rgba) -> PlotSpec {
    PlotSpec {
        style: PlotStyle::Columns,
        ..line(id, title, color)
    }
}

/// Returns a dotted level titled `title` at `value` in `color`.
fn dotted(title: &'static str, value: f64, color: Rgba) -> LevelSpec {
    LevelSpec {
        style: LineStyle::Dotted,
        ..level(title, value, color)
    }
}

// ------------------------------------------------------------ private primitives

/// Returns the larger of `a` and `b`, or missing when either is missing.
fn max_or_na(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        NA
    } else {
        a.max(b)
    }
}

/// Returns the smaller of `a` and `b`, or missing when either is missing.
fn min_or_na(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        NA
    } else {
        a.min(b)
    }
}

/// Rate of change in percent against the value `len` bars ago.
#[derive(Clone, Debug)]
struct Roc(ta::Prev);

impl Roc {
    /// Returns a rate of change over `len` bars.
    fn new(len: usize) -> Self {
        Self(ta::Prev::new(len))
    }

    /// Consumes `value` and returns `100 * (value - past) / past`, or missing.
    fn update(&mut self, value: f64) -> f64 {
        let past = self.0.update(value);
        100.0 * safe_div(value - past, past)
    }
}

/// Volume-weighted moving average: the average of price times volume over
/// the average volume.
#[derive(Clone, Debug)]
struct Vwma {
    /// Average of price times volume.
    weighted: ta::Sma,
    /// Average volume.
    volume: ta::Sma,
}

impl Vwma {
    /// Returns a volume-weighted average over `len` bars.
    fn new(len: usize) -> Self {
        Self {
            weighted: ta::Sma::new(len),
            volume: ta::Sma::new(len),
        }
    }

    /// Consumes `value` traded at `volume` and returns the average, or missing.
    fn update(&mut self, value: f64, volume: f64) -> f64 {
        let weighted = self.weighted.update(value * volume);
        safe_div(weighted, self.volume.update(volume))
    }
}

/// A moving average picked from a settings menu.
#[derive(Clone, Debug)]
enum Average {
    /// Simple moving average.
    Simple(ta::Sma),
    /// Exponential or Wilder smoothing.
    Smoothed(ta::Smooth),
    /// Linearly weighted moving average.
    Weighted(ta::Wma),
    /// Volume-weighted moving average.
    VolumeWeighted(Vwma),
}

impl Average {
    /// Returns the average labelled `name` over `len` bars: `EMA`,
    /// `SMMA (RMA)` or `RMA`, `WMA`, `VWMA`, and otherwise `SMA`.
    fn by_name(name: &str, len: usize) -> Self {
        match name {
            "EMA" => Self::Smoothed(ta::Smooth::ema(len)),
            "SMMA (RMA)" | "RMA" => Self::Smoothed(ta::Smooth::rma(len)),
            "WMA" => Self::Weighted(ta::Wma::new(len)),
            "VWMA" => Self::VolumeWeighted(Vwma::new(len)),
            _ => Self::Simple(ta::Sma::new(len)),
        }
    }

    /// Consumes `value` traded at `volume` and returns the average, or missing.
    fn update(&mut self, value: f64, volume: f64) -> f64 {
        match self {
            Self::Simple(average) => average.update(value),
            Self::Smoothed(average) => average.update(value),
            Self::Weighted(average) => average.update(value),
            Self::VolumeWeighted(average) => average.update(value, volume),
        }
    }
}

// ------------------------------------------------------------ studies

/// Relative strength index with an optional moving average of it.
#[derive(Clone)]
struct RsiStudy {
    /// Price source.
    source: PriceSource,
    /// Wilder-smoothed relative strength index.
    rsi: ta::Rsi,
    /// Average of the index, absent when the type is `None`.
    average: Option<Average>,
}

impl Study for RsiStudy {
    /// Returns the index of the source including `bar` and its average.
    fn update(&mut self, bar: &Bar) -> Step {
        let rsi = self.rsi.update(self.source.of(bar));
        let average = self
            .average
            .as_mut()
            .map_or(NA, |average| average.update(rsi, bar.volume));
        Step::of(vec![rsi, average])
    }

    clone_checkpoint!();
}

/// Creates a relative strength index from `params`; `context` is unused.
fn create_rsi(params: &Params, _context: &Context) -> Box<dyn Study> {
    let kind = params.text("ma");
    Box::new(RsiStudy {
        source: params.source("source"),
        rsi: ta::Rsi::new(params.len("length")),
        average: (kind != "None").then(|| Average::by_name(kind, params.len("ma_length"))),
    })
}

/// Moving average convergence divergence with a colored histogram.
#[derive(Clone)]
struct Macd {
    /// Price source.
    source: PriceSource,
    /// Fast average of the source.
    fast: Average,
    /// Slow average of the source.
    slow: Average,
    /// Signal average of the MACD line.
    signal: Average,
    /// Histogram of the previous bar, or missing.
    previous_histogram: f64,
}

impl Study for Macd {
    /// Returns the histogram, MACD and signal lines including `bar`, with
    /// the histogram colored by sign and by whether it rose.
    fn update(&mut self, bar: &Bar) -> Step {
        let value = self.source.of(bar);
        let macd = self.fast.update(value, bar.volume) - self.slow.update(value, bar.volume);
        let signal = self.signal.update(macd, bar.volume);
        let histogram = macd - signal;
        // A comparison with a missing value is false, as on charting platforms.
        let rising = self.previous_histogram < histogram;
        let color = match (histogram >= 0.0, rising) {
            (true, true) => GROW_ABOVE,
            (true, false) => FALL_ABOVE,
            (false, true) => GROW_BELOW,
            (false, false) => FALL_BELOW,
        };
        self.previous_histogram = histogram;
        Step {
            fill_colors: Vec::new(),
            values: vec![histogram, macd, signal],
            colors: vec![Some(color), None, None],
        }
    }

    clone_checkpoint!();
}

/// Creates a MACD from `params`; `context` is unused.
fn create_macd(params: &Params, _context: &Context) -> Box<dyn Study> {
    let oscillator = params.text("osc_ma");
    Box::new(Macd {
        source: params.source("source"),
        fast: Average::by_name(oscillator, params.len("fast")),
        slow: Average::by_name(oscillator, params.len("slow")),
        signal: Average::by_name(params.text("signal_ma"), params.len("signal")),
        previous_histogram: NA,
    })
}

/// Smoothed stochastic of price, or of an RSI for Stochastic RSI.
#[derive(Clone)]
struct Stochastic {
    /// Raw %K over the lookback.
    stoch: ta::Stoch,
    /// Smoothing of %K.
    k: ta::Sma,
    /// %D, the average of smoothed %K.
    d: ta::Sma,
    /// Source and RSI whose stochastic is taken, or `None` for price.
    rsi: Option<(PriceSource, ta::Rsi)>,
}

impl Study for Stochastic {
    /// Returns %K and %D including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let raw = match &mut self.rsi {
            Some((source, rsi)) => {
                let value = rsi.update(source.of(bar));
                self.stoch.update(value, value, value)
            }
            None => self.stoch.update(bar.close, bar.high, bar.low),
        };
        let k = self.k.update(raw);
        Step::of(vec![k, self.d.update(k)])
    }

    clone_checkpoint!();
}

/// Creates a price stochastic from `params`; `context` is unused.
fn create_stoch(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Stochastic {
        stoch: ta::Stoch::new(params.len("k")),
        k: ta::Sma::new(params.len("k_smooth")),
        d: ta::Sma::new(params.len("d")),
        rsi: None,
    })
}

/// Creates a stochastic RSI from `params`; `context` is unused.
fn create_stochrsi(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Stochastic {
        stoch: ta::Stoch::new(params.len("stoch_length")),
        k: ta::Sma::new(params.len("k")),
        d: ta::Sma::new(params.len("d")),
        rsi: Some((
            params.source("source"),
            ta::Rsi::new(params.len("rsi_length")),
        )),
    })
}

/// Commodity channel index: distance from the average in units of 0.015
/// mean absolute deviations.
#[derive(Clone)]
struct Cci {
    /// Price source.
    source: PriceSource,
    /// Simple average of the source.
    average: ta::Sma,
    /// Mean absolute deviation of the source.
    deviation: ta::MeanDeviation,
}

impl Study for Cci {
    /// Returns the index of the source including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let value = self.source.of(bar);
        let average = self.average.update(value);
        let deviation = self.deviation.update(value);
        Step::of(vec![safe_div(value - average, 0.015 * deviation)])
    }

    clone_checkpoint!();
}

/// Creates a commodity channel index from `params`; `context` is unused.
fn create_cci(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(Cci {
        source: params.source("source"),
        average: ta::Sma::new(len),
        deviation: ta::MeanDeviation::new(len),
    })
}

/// Momentum: the change of the source over the lookback.
#[derive(Clone)]
struct Momentum {
    /// Price source.
    source: PriceSource,
    /// Change over the lookback.
    change: ta::Change,
}

impl Study for Momentum {
    /// Returns the change of the source including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        Step::of(vec![self.change.update(self.source.of(bar))])
    }

    clone_checkpoint!();
}

/// Creates a momentum study from `params`; `context` is unused.
fn create_mom(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Momentum {
        source: params.source("source"),
        change: ta::Change::new(params.len("length")),
    })
}

/// Rate of change of the source in percent.
#[derive(Clone)]
struct RateOfChange {
    /// Price source.
    source: PriceSource,
    /// Percent change over the lookback.
    roc: Roc,
}

impl Study for RateOfChange {
    /// Returns the percent change of the source including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        Step::of(vec![self.roc.update(self.source.of(bar))])
    }

    clone_checkpoint!();
}

/// Creates a rate of change from `params`; `context` is unused.
fn create_roc(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(RateOfChange {
        source: params.source("source"),
        roc: Roc::new(params.len("length")),
    })
}

/// Williams %R: the source's distance below the highest high, in percent
/// of the high-low range.
#[derive(Clone)]
struct WilliamsR {
    /// Price source.
    source: PriceSource,
    /// Highest high of the lookback.
    highest: ta::Extreme,
    /// Lowest low of the lookback.
    lowest: ta::Extreme,
}

impl Study for WilliamsR {
    /// Returns %R in `[-100, 0]` including `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let highest = self.highest.update(bar.high);
        let lowest = self.lowest.update(bar.low);
        Step::of(vec![
            100.0 * safe_div(self.source.of(bar) - highest, highest - lowest),
        ])
    }

    clone_checkpoint!();
}

/// Creates a Williams %R from `params`; `context` is unused.
fn create_willr(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(WilliamsR {
        source: params.source("source"),
        highest: ta::Extreme::highest(len),
        lowest: ta::Extreme::lowest(len),
    })
}

/// Awesome Oscillator: 5-bar minus 34-bar simple average of the median price.
#[derive(Clone)]
struct Awesome {
    /// Five-bar average of the median price.
    fast: ta::Sma,
    /// Thirty-four-bar average of the median price.
    slow: ta::Sma,
    /// Oscillator value of the previous bar, or missing.
    previous: f64,
}

impl Study for Awesome {
    /// Returns the oscillator including `bar`, colored by whether it rose.
    fn update(&mut self, bar: &Bar) -> Step {
        let median = PriceSource::Hl2.of(bar);
        let ao = self.fast.update(median) - self.slow.update(median);
        let difference = ao - self.previous;
        self.previous = ao;
        // A missing difference is not `<= 0`, so it takes the rising color.
        let color = if difference <= 0.0 {
            palette::RED
        } else {
            palette::GREEN
        };
        Step {
            fill_colors: Vec::new(),
            values: vec![ao],
            colors: vec![Some(color)],
        }
    }

    clone_checkpoint!();
}

/// Creates an Awesome Oscillator; it has no inputs and ignores `context`.
fn create_ao(_params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Awesome {
        fast: ta::Sma::new(5),
        slow: ta::Sma::new(34),
        previous: NA,
    })
}

/// Ultimate Oscillator: weighted average of buying pressure over true range
/// on three lookbacks.
#[derive(Clone)]
struct Ultimate {
    /// Close of the previous bar, or missing on the first bar.
    previous_close: f64,
    /// Rolling sums of buying pressure and true range per lookback, fast first.
    sums: [(ta::Sum, ta::Sum); 3],
}

impl Study for Ultimate {
    /// Returns the oscillator including `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        // Missing on the first bar: the bound is taken against a missing
        // previous close, as on charting platforms.
        let high = max_or_na(bar.high, self.previous_close);
        let low = min_or_na(bar.low, self.previous_close);
        self.previous_close = bar.close;
        let pressure = bar.close - low;
        let range = high - low;
        let [fast, middle, slow] = self
            .sums
            .each_mut()
            .map(|(pressures, ranges)| safe_div(pressures.update(pressure), ranges.update(range)));
        Step::of(vec![100.0 * (4.0 * fast + 2.0 * middle + slow) / 7.0])
    }

    clone_checkpoint!();
}

/// Creates an Ultimate Oscillator from `params`; `context` is unused.
fn create_uo(params: &Params, _context: &Context) -> Box<dyn Study> {
    let sums = |id: &str| {
        let len = params.len(id);
        (ta::Sum::new(len), ta::Sum::new(len))
    };
    Box::new(Ultimate {
        previous_close: NA,
        sums: [sums("fast"), sums("middle"), sums("slow")],
    })
}

/// True strength index: double-smoothed change over double-smoothed
/// absolute change, with a signal line.
#[derive(Clone)]
struct TrueStrength {
    /// One-bar change of the close.
    change: ta::Change,
    /// Long smoothing of the change.
    change_long: ta::Smooth,
    /// Short smoothing of the long-smoothed change.
    change_short: ta::Smooth,
    /// Long smoothing of the absolute change.
    absolute_long: ta::Smooth,
    /// Short smoothing of the long-smoothed absolute change.
    absolute_short: ta::Smooth,
    /// Signal average of the index.
    signal: ta::Smooth,
}

impl Study for TrueStrength {
    /// Returns the index and its signal including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let change = self.change.update(bar.close);
        let smoothed = self.change_short.update(self.change_long.update(change));
        let absolute = self
            .absolute_short
            .update(self.absolute_long.update(change.abs()));
        let tsi = 100.0 * safe_div(smoothed, absolute);
        Step::of(vec![tsi, self.signal.update(tsi)])
    }

    clone_checkpoint!();
}

/// Creates a true strength index from `params`; `context` is unused.
fn create_tsi(params: &Params, _context: &Context) -> Box<dyn Study> {
    let (long, short) = (params.len("long"), params.len("short"));
    Box::new(TrueStrength {
        change: ta::Change::new(1),
        change_long: ta::Smooth::ema(long),
        change_short: ta::Smooth::ema(short),
        absolute_long: ta::Smooth::ema(long),
        absolute_short: ta::Smooth::ema(short),
        signal: ta::Smooth::ema(params.len("signal")),
    })
}

/// Chande Momentum Oscillator: net of up and down moves over their total.
#[derive(Clone)]
struct ChandeMomentum {
    /// Price source.
    source: PriceSource,
    /// One-bar change of the source.
    change: ta::Change,
    /// Rolling sum of up moves.
    up: ta::Sum,
    /// Rolling sum of down moves.
    down: ta::Sum,
}

impl Study for ChandeMomentum {
    /// Returns the oscillator in `[-100, 100]` including `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let change = self.change.update(self.source.of(bar));
        // Matches the platform's split: a missing change counts as a zero up
        // move and a missing down move.
        let (up, down) = if change >= 0.0 {
            (change, 0.0)
        } else {
            (0.0, -change)
        };
        let up = self.up.update(up);
        let down = self.down.update(down);
        Step::of(vec![100.0 * safe_div(up - down, up + down)])
    }

    clone_checkpoint!();
}

/// Creates a Chande Momentum Oscillator from `params`; `context` is unused.
fn create_cmo(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(ChandeMomentum {
        source: params.source("source"),
        change: ta::Change::new(1),
        up: ta::Sum::new(len),
        down: ta::Sum::new(len),
    })
}

/// Ehlers' Fisher Transform of the median price's position in its range.
#[derive(Clone)]
struct Fisher {
    /// Highest median price of the lookback.
    highest: ta::Extreme,
    /// Lowest median price of the lookback.
    lowest: ta::Extreme,
    /// Smoothed, clamped position of the previous bar, or missing.
    value: f64,
    /// Transform of the previous bar, or missing.
    fisher: f64,
}

impl Study for Fisher {
    /// Returns the transform including `bar` and its trigger, the previous
    /// bar's transform.
    fn update(&mut self, bar: &Bar) -> Step {
        let median = PriceSource::Hl2.of(bar);
        let highest = self.highest.update(median);
        let lowest = self.lowest.update(median);
        let position = safe_div(median - lowest, highest - lowest) - 0.5;
        let raw = 0.66 * position + 0.67 * ta::nz(self.value, 0.0);
        // Clamp short of ±1 so the logarithm stays finite; a missing value
        // stays missing.
        let value = if raw > 0.99 {
            0.999
        } else if raw < -0.99 {
            -0.999
        } else {
            raw
        };
        let trigger = self.fisher;
        let fisher = 0.5 * ((1.0 + value) / (1.0 - value)).ln() + 0.5 * ta::nz(trigger, 0.0);
        self.value = value;
        self.fisher = fisher;
        Step::of(vec![fisher, trigger])
    }

    clone_checkpoint!();
}

/// Creates a Fisher Transform from `params`; `context` is unused.
fn create_fisher(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(Fisher {
        highest: ta::Extreme::highest(len),
        lowest: ta::Extreme::lowest(len),
        value: NA,
        fisher: NA,
    })
}

/// Percentage price oscillator: short minus long average over the long one.
#[derive(Clone)]
struct PriceOscillator {
    /// Price source.
    source: PriceSource,
    /// Short average.
    short: Average,
    /// Long average.
    long: Average,
}

impl Study for PriceOscillator {
    /// Returns the oscillator in percent including `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let value = self.source.of(bar);
        let short = self.short.update(value, bar.volume);
        let long = self.long.update(value, bar.volume);
        Step::of(vec![100.0 * safe_div(short - long, long)])
    }

    clone_checkpoint!();
}

/// Creates a price oscillator from `params`; `context` is unused.
fn create_ppo(params: &Params, _context: &Context) -> Box<dyn Study> {
    let kind = if params.bool("exp") { "EMA" } else { "SMA" };
    Box::new(PriceOscillator {
        source: params.source("source"),
        short: Average::by_name(kind, params.len("short")),
        long: Average::by_name(kind, params.len("long")),
    })
}

/// Pring's Know Sure Thing: weighted sum of four smoothed rates of change.
#[derive(Clone)]
struct KnowSureThing {
    /// Rate of change and its smoothing per component, weights 1 to 4.
    parts: [(Roc, ta::Sma); 4],
    /// Signal average of the sum.
    signal: ta::Sma,
}

impl Study for KnowSureThing {
    /// Returns the sum and its signal including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let kst = self
            .parts
            .iter_mut()
            .zip(1_u8..)
            .map(|((roc, average), weight)| {
                f64::from(weight) * average.update(roc.update(bar.close))
            })
            .sum::<f64>();
        Step::of(vec![kst, self.signal.update(kst)])
    }

    clone_checkpoint!();
}

/// Creates a Know Sure Thing from `params`; `context` is unused.
fn create_kst(params: &Params, _context: &Context) -> Box<dyn Study> {
    let part = |roc: &str, sma: &str| (Roc::new(params.len(roc)), ta::Sma::new(params.len(sma)));
    Box::new(KnowSureThing {
        parts: [
            part("roc1", "sma1"),
            part("roc2", "sma2"),
            part("roc3", "sma3"),
            part("roc4", "sma4"),
        ],
        signal: ta::Sma::new(params.len("signal")),
    })
}

/// Coppock Curve: weighted average of the sum of a long and a short rate of
/// change.
#[derive(Clone)]
struct Coppock {
    /// Price source.
    source: PriceSource,
    /// Long rate of change.
    long: Roc,
    /// Short rate of change.
    short: Roc,
    /// Weighted average of the sum.
    average: ta::Wma,
}

impl Study for Coppock {
    /// Returns the curve including `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let value = self.source.of(bar);
        let sum = self.long.update(value) + self.short.update(value);
        Step::of(vec![self.average.update(sum)])
    }

    clone_checkpoint!();
}

/// Creates a Coppock Curve from `params`; `context` is unused.
fn create_coppock(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Coppock {
        source: params.source("source"),
        long: Roc::new(params.len("long_roc")),
        short: Roc::new(params.len("short_roc")),
        average: ta::Wma::new(params.len("wma")),
    })
}

/// Elder's Bull Bear Power: bull power plus bear power around an EMA.
#[derive(Clone)]
struct BullBearPower {
    /// Exponential average of the close.
    average: ta::Smooth,
}

impl Study for BullBearPower {
    /// Returns `(high - ema) + (low - ema)` for `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let average = self.average.update(bar.close);
        Step::of(vec![(bar.high - average) + (bar.low - average)])
    }

    clone_checkpoint!();
}

/// Creates a Bull Bear Power study from `params`; `context` is unused.
fn create_bbp(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(BullBearPower {
        average: ta::Smooth::ema(params.len("length")),
    })
}

/// Elder Force Index: exponential average of close change times volume.
#[derive(Clone)]
struct ElderForce {
    /// One-bar change of the close.
    change: ta::Change,
    /// Exponential average of the force.
    average: ta::Smooth,
}

impl Study for ElderForce {
    /// Returns the smoothed force including `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let force = self.change.update(bar.close) * bar.volume;
        Step::of(vec![self.average.update(force)])
    }

    clone_checkpoint!();
}

/// Creates an Elder Force Index from `params`; `context` is unused.
fn create_efi(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(ElderForce {
        change: ta::Change::new(1),
        average: ta::Smooth::ema(params.len("length")),
    })
}

/// Balance of Power: the bar's body over its range.
#[derive(Clone)]
struct BalanceOfPower;

impl Study for BalanceOfPower {
    /// Returns `(close - open) / (high - low)` for `bar`, or missing on a
    /// zero range.
    fn update(&mut self, bar: &Bar) -> Step {
        Step::of(vec![safe_div(bar.close - bar.open, bar.high - bar.low)])
    }

    clone_checkpoint!();
}

/// Creates a Balance of Power study; it has no inputs and ignores `context`.
fn create_bop(_params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(BalanceOfPower)
}

/// Average true range with a selectable smoothing.
#[derive(Clone)]
struct AverageTrueRange {
    /// True range; the first bar uses its high-low range.
    range: ta::TrueRange,
    /// Smoothing of the range.
    average: Average,
}

impl Study for AverageTrueRange {
    /// Returns the smoothed true range including `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let range = self.range.update(bar.high, bar.low, bar.close);
        Step::of(vec![self.average.update(range, bar.volume)])
    }

    clone_checkpoint!();
}

/// Creates an average true range from `params`; `context` is unused.
fn create_atr(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(AverageTrueRange {
        range: ta::TrueRange::default(),
        average: Average::by_name(params.text("smoothing"), params.len("length")),
    })
}

/// Historical volatility: annualized standard deviation of log returns.
#[derive(Clone)]
struct HistoricalVolatility {
    /// Close of the previous bar, or missing on the first bar.
    previous_close: f64,
    /// Population standard deviation of the log returns.
    deviation: ta::Stdev,
    /// Square root of the number of periods per year.
    annualization: f64,
}

impl Study for HistoricalVolatility {
    /// Returns the volatility in percent including `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let ratio = safe_div(bar.close, self.previous_close);
        self.previous_close = bar.close;
        let deviation = self.deviation.update(ratio.ln());
        Step::of(vec![100.0 * deviation * self.annualization])
    }

    clone_checkpoint!();
}

/// Creates a historical volatility from `params`, annualized for the bar
/// width in `context`.
///
/// Matching the charting-platform definition, a year has 365 periods when
/// bars are one day or shorter (or the width is unknown) and 365 / 7 weekly
/// periods otherwise, whatever the actual bar width.
fn create_hv(params: &Params, context: &Context) -> Box<dyn Study> {
    let periods_per_bar = if context.interval_ms <= DAY_MS {
        1.0
    } else {
        7.0
    };
    Box::new(HistoricalVolatility {
        previous_close: NA,
        deviation: ta::Stdev::new(params.len("length")),
        annualization: (365.0_f64 / periods_per_bar).sqrt(),
    })
}

/// Population standard deviation of a price source.
#[derive(Clone)]
struct StandardDeviation {
    /// Price source.
    source: PriceSource,
    /// Rolling population standard deviation.
    deviation: ta::Stdev,
}

impl Study for StandardDeviation {
    /// Returns the deviation of the source including `bar`, or missing.
    fn update(&mut self, bar: &Bar) -> Step {
        Step::of(vec![self.deviation.update(self.source.of(bar))])
    }

    clone_checkpoint!();
}

/// Creates a standard deviation from `params`; `context` is unused.
fn create_stdev(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(StandardDeviation {
        source: params.source("source"),
        deviation: ta::Stdev::new(params.len("length")),
    })
}

// ------------------------------------------------------------ registry

/// Returns the built-ins of this family.
pub(crate) fn builtins() -> Vec<Builtin> {
    use Category::{Oscillator as O, Volatility as V};
    vec![
        Builtin {
            spec: with_bands(
                pane(
                    "rsi",
                    "Relative Strength Index",
                    "RSI",
                    O,
                    vec![
                        int("length", "RSI Length", 14, 1, 5000).in_group("RSI Settings"),
                        source("close").in_group("RSI Settings"),
                        choice("ma", "Type", "SMA", RSI_MA).in_group("Smoothing"),
                        int("ma_length", "Length", 14, 1, 5000).in_group("Smoothing"),
                    ],
                    vec![
                        line("rsi", "RSI", palette::PURPLE),
                        line("rsi_ma", "RSI-based MA", YELLOW),
                    ],
                ),
                70.0,
                50.0,
                30.0,
                PURPLE_BAND,
            ),
            create: create_rsi,
        },
        Builtin {
            spec: with_zero(formatted(
                pane(
                    "macd",
                    "MACD",
                    "MACD",
                    O,
                    vec![
                        int("fast", "Fast Length", 12, 1, 5000),
                        int("slow", "Slow Length", 26, 1, 5000),
                        source("close"),
                        int("signal", "Signal Smoothing", 9, 1, 50),
                        choice("osc_ma", "Oscillator MA Type", "EMA", OSC_MA),
                        choice("signal_ma", "Signal Line MA Type", "EMA", OSC_MA),
                    ],
                    vec![
                        columns("histogram", "Histogram", GROW_ABOVE),
                        line("macd", "MACD", palette::BLUE),
                        line("signal", "Signal line", palette::ORANGE),
                    ],
                ),
                Format::Price,
            )),
            create: create_macd,
        },
        Builtin {
            spec: with_bands(
                pane(
                    "stoch",
                    "Stochastic",
                    "Stoch",
                    O,
                    vec![
                        int("k", "%K Length", 14, 1, 5000),
                        int("k_smooth", "%K Smoothing", 1, 1, 5000),
                        int("d", "%D Smoothing", 3, 1, 5000),
                    ],
                    vec![
                        line("k", "%K", palette::BLUE),
                        line("d", "%D", palette::ORANGE),
                    ],
                ),
                80.0,
                50.0,
                20.0,
                BLUE_BAND,
            ),
            create: create_stoch,
        },
        Builtin {
            spec: with_bands(
                pane(
                    "stochrsi",
                    "Stochastic RSI",
                    "Stoch RSI",
                    O,
                    vec![
                        int("k", "K", 3, 1, 5000),
                        int("d", "D", 3, 1, 5000),
                        int("rsi_length", "RSI Length", 14, 1, 5000),
                        int("stoch_length", "Stochastic Length", 14, 1, 5000),
                        source("close"),
                    ],
                    vec![
                        line("k", "K", palette::BLUE),
                        line("d", "D", palette::ORANGE),
                    ],
                ),
                80.0,
                50.0,
                20.0,
                BLUE_BAND,
            ),
            create: create_stochrsi,
        },
        Builtin {
            spec: with_bands(
                pane(
                    "cci",
                    "Commodity Channel Index",
                    "CCI",
                    O,
                    vec![length(20), source("hlc3")],
                    vec![line("cci", "CCI", palette::BLUE)],
                ),
                100.0,
                0.0,
                -100.0,
                BLUE_BAND,
            ),
            create: create_cci,
        },
        Builtin {
            spec: with_zero(formatted(
                pane(
                    "mom",
                    "Momentum",
                    "Mom",
                    O,
                    vec![length(10), source("close")],
                    vec![line("mom", "Momentum", palette::BLUE)],
                ),
                Format::Price,
            )),
            create: create_mom,
        },
        Builtin {
            spec: with_zero(pane(
                "roc",
                "Rate Of Change",
                "ROC",
                O,
                vec![length(9), source("close")],
                vec![line("roc", "ROC", palette::BLUE)],
            )),
            create: create_roc,
        },
        Builtin {
            spec: with_bands(
                pane(
                    "willr",
                    "Williams %R",
                    "%R",
                    O,
                    vec![length(14), source("close")],
                    vec![line("willr", "%R", palette::PURPLE)],
                ),
                -20.0,
                -50.0,
                -80.0,
                PURPLE_BAND,
            ),
            create: create_willr,
        },
        Builtin {
            spec: formatted(
                pane(
                    "ao",
                    "Awesome Oscillator",
                    "AO",
                    O,
                    Vec::new(),
                    vec![columns("ao", "AO", palette::GREEN)],
                ),
                Format::Price,
            ),
            create: create_ao,
        },
        Builtin {
            spec: pane(
                "uo",
                "Ultimate Oscillator",
                "UO",
                O,
                vec![
                    int("fast", "Fast Length", 7, 1, 5000),
                    int("middle", "Middle Length", 14, 1, 5000),
                    int("slow", "Slow Length", 28, 1, 5000),
                ],
                vec![line("uo", "UO", palette::RED)],
            ),
            create: create_uo,
        },
        Builtin {
            spec: with_zero(pane(
                "tsi",
                "True Strength Index",
                "TSI",
                O,
                vec![
                    int("long", "Long Length", 25, 1, 5000),
                    int("short", "Short Length", 13, 1, 5000),
                    int("signal", "Signal Length", 13, 1, 5000),
                ],
                vec![
                    line("tsi", "True Strength Index", palette::BLUE),
                    line("signal", "Signal", PINK),
                ],
            )),
            create: create_tsi,
        },
        Builtin {
            spec: with_zero(pane(
                "cmo",
                "Chande Momentum Oscillator",
                "ChandeMO",
                O,
                vec![length(9), source("close")],
                vec![line("cmo", "Chande MO", palette::BLUE)],
            )),
            create: create_cmo,
        },
        Builtin {
            spec: Spec {
                levels: vec![
                    level("1.5", 1.5, PINK),
                    dotted("0.75", 0.75, LEVEL),
                    level("0", 0.0, PINK),
                    dotted("-0.75", -0.75, LEVEL),
                    level("-1.5", -1.5, PINK),
                ],
                ..pane(
                    "fisher",
                    "Fisher Transform",
                    "Fisher",
                    O,
                    vec![length(9)],
                    vec![
                        line("fisher", "Fisher", palette::BLUE),
                        line("trigger", "Trigger", palette::ORANGE),
                    ],
                )
            },
            create: create_fisher,
        },
        Builtin {
            spec: with_zero(pane(
                "ppo",
                "Price Oscillator",
                "PPO",
                O,
                vec![
                    int("short", "Short Length", 10, 1, 5000),
                    int("long", "Long Length", 21, 1, 5000),
                    source("close"),
                    flag("exp", "Use Exponential MA", false),
                ],
                vec![line("ppo", "Price Oscillator", palette::BLUE)],
            )),
            create: create_ppo,
        },
        Builtin {
            spec: with_zero(formatted(
                pane(
                    "kst",
                    "Know Sure Thing",
                    "KST",
                    O,
                    vec![
                        int("roc1", "ROC Length #1", 10, 1, 5000),
                        int("roc2", "ROC Length #2", 15, 1, 5000),
                        int("roc3", "ROC Length #3", 20, 1, 5000),
                        int("roc4", "ROC Length #4", 30, 1, 5000),
                        int("sma1", "SMA Length #1", 10, 1, 5000),
                        int("sma2", "SMA Length #2", 10, 1, 5000),
                        int("sma3", "SMA Length #3", 10, 1, 5000),
                        int("sma4", "SMA Length #4", 15, 1, 5000),
                        int("signal", "Signal Line Length", 9, 1, 5000),
                    ],
                    vec![
                        line("kst", "KST", palette::GREEN),
                        line("signal", "Signal", palette::RED),
                    ],
                ),
                Format::Fixed { precision: 4 },
            )),
            create: create_kst,
        },
        Builtin {
            spec: pane(
                "coppock",
                "Coppock Curve",
                "Coppock Curve",
                O,
                vec![
                    int("wma", "WMA Length", 10, 1, 5000),
                    int("long_roc", "Long RoC Length", 14, 1, 5000),
                    int("short_roc", "Short RoC Length", 11, 1, 5000),
                    source("close"),
                ],
                vec![line("coppock", "Coppock Curve", palette::BLUE)],
            ),
            create: create_coppock,
        },
        Builtin {
            spec: formatted(
                pane(
                    "bbp",
                    "Bull Bear Power",
                    "BBP",
                    O,
                    vec![length(13)],
                    vec![columns("bbp", "BBPower", palette::BLUE)],
                ),
                Format::Price,
            ),
            create: create_bbp,
        },
        Builtin {
            spec: with_zero(formatted(
                pane(
                    "efi",
                    "Elder Force Index",
                    "EFI",
                    O,
                    vec![length(13)],
                    vec![line("efi", "Elder Force Index", palette::RED)],
                ),
                Format::Volume,
            )),
            create: create_efi,
        },
        Builtin {
            spec: pane(
                "bop",
                "Balance of Power",
                "BOP",
                O,
                Vec::new(),
                vec![line("bop", "BOP", palette::RED)],
            ),
            create: create_bop,
        },
        Builtin {
            spec: formatted(
                pane(
                    "atr",
                    "Average True Range",
                    "ATR",
                    V,
                    vec![length(14), choice("smoothing", "Smoothing", "RMA", ATR_MA)],
                    vec![line("atr", "ATR", DARK_RED)],
                ),
                Format::Price,
            ),
            create: create_atr,
        },
        Builtin {
            spec: pane(
                "hv",
                "Historical Volatility",
                "HV",
                V,
                vec![length(10)],
                vec![line("hv", "HV", palette::BLUE)],
            ),
            create: create_hv,
        },
        Builtin {
            spec: formatted(
                pane(
                    "stdev",
                    "Standard Deviation",
                    "StDev",
                    V,
                    vec![length(20), source("close")],
                    vec![line("stdev", "StDev", palette::BLUE)],
                ),
                Format::Price,
            ),
            create: create_stdev,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::families::testing::{
        MINUTE_MS, assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };
    use crate::params::Value;

    /// Missing value, abbreviated for expected series.
    const N: f64 = f64::NAN;

    /// Returns `count` closes that rise, fall and flatten so that every
    /// study warms up and changes direction.
    fn wiggly(count: usize) -> Vec<f64> {
        (0..count)
            .map(|index| {
                let x = index as f64;
                100.0 + (x * 0.37).sin() * 5.0 + (x * 0.05).cos() * 12.0 + x * 0.03
            })
            .collect()
    }

    /// Returns one-minute bars whose open, high, low and close all equal
    /// each of `prices`, with volume 100.
    fn point_bars(prices: &[f64]) -> Vec<Bar> {
        prices
            .iter()
            .enumerate()
            .map(|(index, &price)| {
                Bar::new(index as i64 * MINUTE_MS, price, price, price, price, 100.0)
            })
            .collect()
    }

    /// Asserts that `id` streams like its batch with `overrides` on a long
    /// wiggly series.
    fn assert_streams(id: &str, overrides: &[(&str, Value)]) {
        assert_incremental_matches_batch(id, overrides, &bars_from_closes(&wiggly(120)));
    }

    /// Checks that this module registers exactly its 22 IDs.
    #[test]
    fn registers_exactly_the_oscillator_family() {
        let mut ids: Vec<_> = builtins().iter().map(|builtin| builtin.spec.id).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            [
                "ao", "atr", "bbp", "bop", "cci", "cmo", "coppock", "efi", "fisher", "hv", "kst",
                "macd", "mom", "ppo", "roc", "rsi", "stdev", "stoch", "stochrsi", "tsi", "uo",
                "willr",
            ]
        );
        for builtin in builtins() {
            assert_eq!(
                builtin.spec.placement,
                Placement::Pane,
                "{}",
                builtin.spec.id
            );
        }
    }

    /// Checks RSI values, its warmup, the flat case and the optional average.
    #[test]
    fn rsi_and_its_average() {
        // Changes +2, -1 seed gain 1.0 and loss 0.5 (RSI 200/3); then +1
        // gives gain 1.0 and loss 0.25 (RSI 80). SMA(2) of those is 220/3.
        let bars = bars_from_closes(&[10.0, 12.0, 11.0, 12.0]);
        let overrides = [("length", 2.into()), ("ma_length", 2.into())];
        let output = run("rsi", &overrides, &bars);
        assert_close(&output.plots[0], &[N, N, 200.0 / 3.0, 80.0]);
        assert_close(&output.plots[1], &[N, N, N, 220.0 / 3.0]);
        let none = run("rsi", &[("length", 2.into()), ("ma", "None".into())], &bars);
        assert_close(&none.plots[1], &[N; 4]);
        // No losses at all reads 100, as on charting platforms.
        let flat = run("rsi", &[("length", 2.into())], &bars_from_closes(&[5.0; 4]));
        assert_close(&flat.plots[0], &[N, N, 100.0, 100.0]);
        for kind in RSI_MA {
            assert_streams("rsi", &[("ma", (*kind).into())]);
        }
    }

    /// Checks MACD lines, the histogram colors, warmup and the flat case.
    #[test]
    fn macd_lines_and_histogram_colors() {
        // EMA(2): -, 3/2, 19/6, 103/18, 499/54. EMA(3): -, -, 7/3, 14/3, 47/6.
        // MACD: -, -, 5/6, 19/18, 38/27. Signal EMA(2): 17/18, 203/162.
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 7.0, 11.0]);
        let overrides = [("fast", 2.into()), ("slow", 3.into()), ("signal", 2.into())];
        let output = run("macd", &overrides, &bars);
        assert_close(
            &output.plots[1],
            &[N, N, 5.0 / 6.0, 19.0 / 18.0, 38.0 / 27.0],
        );
        assert_close(&output.plots[2], &[N, N, N, 17.0 / 18.0, 203.0 / 162.0]);
        assert_close(&output.plots[0], &[N, N, N, 1.0 / 9.0, 25.0 / 162.0]);
        // The first histogram has no predecessor, so it does not count as rising.
        assert_eq!(output.colors[0][3], Some(FALL_ABOVE));
        assert_eq!(output.colors[0][4], Some(GROW_ABOVE));
        assert_eq!(output.colors[1][4], None);
        let flat = run("macd", &overrides, &bars_from_closes(&[3.0; 5]));
        assert_close(&flat.plots[0], &[N, N, N, 0.0, 0.0]);
        assert_eq!(flat.colors[0][4], Some(FALL_ABOVE));
        // Negating the closes negates every line: histogram -1/9, -25/162,
        // then -25/972 after a close of -13.
        let below = run(
            "macd",
            &overrides,
            &bars_from_closes(&[-1.0, -2.0, -4.0, -7.0, -11.0, -13.0]),
        );
        assert_close(
            &below.plots[0],
            &[N, N, N, -1.0 / 9.0, -25.0 / 162.0, -25.0 / 972.0],
        );
        assert_eq!(below.colors[0][4], Some(FALL_BELOW));
        assert_eq!(below.colors[0][5], Some(GROW_BELOW));
        assert_streams("macd", &[]);
        assert_streams(
            "macd",
            &[("osc_ma", "SMA".into()), ("signal_ma", "SMA".into())],
        );
    }

    /// Checks the stochastic, its warmup and the zero-range case.
    #[test]
    fn stoch_smooths_k_into_d() {
        // Bars (high, low, close): (2,0,1), (3,0,2), (4,1,3), (4,1,2).
        // %K(2): -, 2/3, 3/4, 1/3 in percent; %D(2): -, -, 425/6, 325/6.
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 2.0]);
        let output = run("stoch", &[("k", 2.into()), ("d", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, 200.0 / 3.0, 75.0, 100.0 / 3.0]);
        assert_close(&output.plots[1], &[N, N, 425.0 / 6.0, 325.0 / 6.0]);
        let flat = run("stoch", &[("k", 2.into())], &point_bars(&[4.0; 4]));
        assert_close(&flat.plots[0], &[N; 4]);
        assert_streams("stoch", &[]);
    }

    /// Checks the stochastic of RSI, its warmup and the flat case.
    #[test]
    fn stochrsi_takes_the_stochastic_of_rsi() {
        // RSI(2): -, -, 200/3, 80, 400/9, 1200/17 (see the RSI test, then a
        // -1 change and a +1 change). Stochastic(3) of RSI: -, -, - (zero
        // range), 100, 0, (1200/17 - 400/9) / (80 - 400/9) = 25/34.
        let bars = bars_from_closes(&[10.0, 12.0, 11.0, 12.0, 11.0, 12.0]);
        let overrides = [
            ("k", 1.into()),
            ("d", 2.into()),
            ("rsi_length", 2.into()),
            ("stoch_length", 3.into()),
        ];
        let output = run("stochrsi", &overrides, &bars);
        assert_close(&output.plots[0], &[N, N, N, 100.0, 0.0, 2500.0 / 34.0]);
        assert_close(&output.plots[1], &[N, N, N, N, 50.0, 1250.0 / 34.0]);
        // A flat series holds RSI at 100, a zero range.
        let flat = run("stochrsi", &overrides, &bars_from_closes(&[5.0; 6]));
        assert_close(&flat.plots[0], &[N; 6]);
        assert_streams("stochrsi", &[]);
    }

    /// Checks CCI values, warmup and the zero-deviation case.
    #[test]
    fn cci_scales_by_mean_deviation() {
        // Window 1,2,6: mean 3, mean deviation 2, (6 - 3) / 0.03 = 100.
        // Window 2,6,6: mean 14/3, deviation 16/9, (4/3) / (0.24/9) = 50.
        let bars = bars_from_closes(&[1.0, 2.0, 6.0, 6.0]);
        let overrides = [("length", 3.into()), ("source", "close".into())];
        let output = run("cci", &overrides, &bars);
        assert_close(&output.plots[0], &[N, N, 100.0, 50.0]);
        let flat = run("cci", &overrides, &bars_from_closes(&[2.0; 4]));
        assert_close(&flat.plots[0], &[N; 4]);
        assert_streams("cci", &[]);
    }

    /// Checks momentum values, warmup and the flat case.
    #[test]
    fn mom_is_the_change_over_the_lookback() {
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 7.0]);
        let output = run("mom", &[("length", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, N, 3.0, 5.0]);
        let flat = run("mom", &[("length", 2.into())], &bars_from_closes(&[3.0; 3]));
        assert_close(&flat.plots[0], &[N, N, 0.0]);
        assert_streams("mom", &[]);
    }

    /// Checks rate of change values, warmup, the flat case and a zero base.
    #[test]
    fn roc_is_the_percent_change() {
        // (4 - 1) / 1 = 300 %, (7 - 2) / 2 = 250 %.
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 7.0]);
        let output = run("roc", &[("length", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, N, 300.0, 250.0]);
        let flat = run("roc", &[("length", 2.into())], &bars_from_closes(&[3.0; 3]));
        assert_close(&flat.plots[0], &[N, N, 0.0]);
        let zero = run(
            "roc",
            &[("length", 1.into())],
            &bars_from_closes(&[0.0, 1.0]),
        );
        assert_close(&zero.plots[0], &[N, N]);
        assert_streams("roc", &[]);
    }

    /// Checks Williams %R values, warmup and the zero-range case.
    #[test]
    fn willr_measures_distance_below_the_high() {
        // Bars (high, low, close): (2,0,1), (3,0,2), (4,1,3), (4,1,2).
        // %R(2): (2-3)/3, (3-4)/4, (2-4)/3 in percent.
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 2.0]);
        let output = run("willr", &[("length", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, -100.0 / 3.0, -25.0, -200.0 / 3.0]);
        let flat = run("willr", &[("length", 2.into())], &point_bars(&[4.0; 3]));
        assert_close(&flat.plots[0], &[N; 3]);
        assert_streams("willr", &[]);
    }

    /// Checks the Awesome Oscillator on a linear series, its colors and warmup.
    #[test]
    fn ao_compares_two_median_averages() {
        // On median prices 0, 1, 2, ... SMA(5) lags 2 and SMA(34) lags 16.5,
        // so AO is 14.5 from the 34th bar on.
        let prices: Vec<f64> = (0..36).map(f64::from).collect();
        let output = run("ao", &[], &point_bars(&prices));
        let mut expected = vec![N; 33];
        expected.extend([14.5; 3]);
        assert_close(&output.plots[0], &expected);
        // The first value has no predecessor and takes the rising color; an
        // unchanged value takes the falling one.
        assert_eq!(output.colors[0][33], Some(palette::GREEN));
        assert_eq!(output.colors[0][34], Some(palette::RED));
        let flat = run("ao", &[], &point_bars(&[7.0; 35]));
        assert_close(&flat.plots[0][33..], &[0.0, 0.0]);
        assert_streams("ao", &[]);
    }

    /// Checks the Ultimate Oscillator, its warmup and the zero-range case.
    #[test]
    fn uo_weights_three_lookbacks() {
        // Bars (open, high, low, close): (1,2,0,1), (1,3,0,2), (2,4,1,3),
        // (3,4,1,2). Against the previous close, buying pressure is -, 2, 2,
        // 1 and true range -, 3, 3, 3. Averages: fast(1) 1/3, middle(2) 1/2,
        // slow(3) 5/9, so UO = 100 * (4/3 + 1 + 5/9) / 7 = 2600/63.
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 2.0]);
        let overrides = [("fast", 1.into()), ("middle", 2.into()), ("slow", 3.into())];
        let output = run("uo", &overrides, &bars);
        assert_close(&output.plots[0], &[N, N, N, 2600.0 / 63.0]);
        let flat = run("uo", &overrides, &point_bars(&[4.0; 5]));
        assert_close(&flat.plots[0], &[N; 5]);
        assert_streams("uo", &[]);
    }

    /// Checks the true strength index, its signal, warmup and the flat case.
    #[test]
    fn tsi_double_smooths_momentum() {
        // Changes -, 1, 2, -1, 3, -1. EMA(2) twice: change 2/3, 41/27,
        // 40/81; absolute change 4/3, 55/27, 134/81. TSI: 50, 820/11,
        // 2000/67. Signal EMA(2): 685/11, then 2/3 * 2000/67 + 1/3 * 685/11.
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 3.0, 6.0, 5.0]);
        let overrides = [
            ("long", 2.into()),
            ("short", 2.into()),
            ("signal", 2.into()),
        ];
        let output = run("tsi", &overrides, &bars);
        assert_close(
            &output.plots[0],
            &[N, N, N, 50.0, 820.0 / 11.0, 2000.0 / 67.0],
        );
        let last = 2.0 / 3.0 * 2000.0 / 67.0 + 685.0 / 33.0;
        assert_close(&output.plots[1], &[N, N, N, N, 685.0 / 11.0, last]);
        let flat = run("tsi", &overrides, &bars_from_closes(&[3.0; 6]));
        assert_close(&flat.plots[0], &[N; 6]);
        assert_streams("tsi", &[]);
    }

    /// Checks the Chande Momentum Oscillator, warmup and the flat case.
    #[test]
    fn cmo_nets_up_and_down_moves() {
        // Changes -, 1, 2, -1. Up sums(2): 3, 2; down sums: 0, 1.
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 3.0]);
        let output = run("cmo", &[("length", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, N, 100.0, 100.0 / 3.0]);
        let flat = run("cmo", &[("length", 2.into())], &bars_from_closes(&[3.0; 4]));
        assert_close(&flat.plots[0], &[N; 4]);
        assert_streams("cmo", &[]);
    }

    /// Checks the Fisher Transform recursion, its trigger, warmup, clamping
    /// and the zero-range case.
    #[test]
    fn fisher_transforms_the_range_position() {
        // Median prices 1, 2, 3, 1 with length 2. Positions in the range:
        // -, 1, 1, 0. Values: 0.33, 0.33 + 0.67 * 0.33, -0.33 + 0.67 * v2.
        let output = run(
            "fisher",
            &[("length", 2.into())],
            &point_bars(&[1.0, 2.0, 3.0, 1.0]),
        );
        let v1 = 0.33;
        let v2 = 0.33 + 0.67 * v1;
        let v3 = -0.33 + 0.67 * v2;
        let transform = |value: f64| 0.5 * ((1.0 + value) / (1.0 - value)).ln();
        let f1 = transform(v1);
        let f2 = transform(v2) + 0.5 * f1;
        let f3 = transform(v3) + 0.5 * f2;
        assert_close(&output.plots[0], &[N, f1, f2, f3]);
        assert_close(&output.plots[1], &[N, N, f1, f2]);
        // A steady climb drives the value past 0.99, where it is clamped.
        let prices: Vec<f64> = (0..40).map(f64::from).collect();
        let climb = run("fisher", &[("length", 2.into())], &point_bars(&prices));
        let limit = 2.0 * transform(0.999);
        assert!(
            climb.plots[0][1..]
                .iter()
                .all(|v| v.is_finite() && *v < limit)
        );
        assert!(climb.plots[0][39] > 0.99 * limit);
        let flat = run("fisher", &[("length", 2.into())], &point_bars(&[4.0; 4]));
        assert_close(&flat.plots[0], &[N; 4]);
        assert_streams("fisher", &[]);
    }

    /// Checks the price oscillator with simple and exponential averages,
    /// warmup, the flat case and a zero long average.
    #[test]
    fn ppo_relates_short_to_long_average() {
        // SMA(2): 3, 11/2; SMA(3): 7/3, 13/3 -> 200/7 and 700/26 percent.
        // EMA(2): 19/6, 103/18; EMA(3): 7/3, 14/3 -> 500/14 and 1900/84.
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 7.0]);
        let overrides = [("short", 2.into()), ("long", 3.into())];
        let simple = run("ppo", &overrides, &bars);
        assert_close(&simple.plots[0], &[N, N, 200.0 / 7.0, 700.0 / 26.0]);
        let exponential = run(
            "ppo",
            &[
                ("short", 2.into()),
                ("long", 3.into()),
                ("exp", true.into()),
            ],
            &bars,
        );
        assert_close(&exponential.plots[0], &[N, N, 500.0 / 14.0, 1900.0 / 84.0]);
        let flat = run("ppo", &overrides, &bars_from_closes(&[3.0; 3]));
        assert_close(&flat.plots[0], &[N, N, 0.0]);
        let zero = run("ppo", &overrides, &bars_from_closes(&[0.0; 3]));
        assert_close(&zero.plots[0], &[N; 3]);
        assert_streams("ppo", &[]);
        assert_streams("ppo", &[("exp", true.into())]);
    }

    /// Checks Know Sure Thing weights, its signal, warmup and the flat case.
    #[test]
    fn kst_weights_four_rates_of_change() {
        // Doubling closes: ROC(1) 100, ROC(2) 300, ROC(3) 700, ROC(4) 1500,
        // so KST = 100 + 2*300 + 3*700 + 4*1500 = 8800 once SMA(2) of ROC(4)
        // has two values.
        let closes: Vec<f64> = (0..7).map(|power| 2.0_f64.powi(power)).collect();
        let overrides = [
            ("roc1", 1.into()),
            ("roc2", 2.into()),
            ("roc3", 3.into()),
            ("roc4", 4.into()),
            ("sma1", 1.into()),
            ("sma2", 1.into()),
            ("sma3", 1.into()),
            ("sma4", 2.into()),
            ("signal", 2.into()),
        ];
        let output = run("kst", &overrides, &bars_from_closes(&closes));
        assert_close(&output.plots[0], &[N, N, N, N, N, 8800.0, 8800.0]);
        assert_close(&output.plots[1], &[N, N, N, N, N, N, 8800.0]);
        let flat = run("kst", &overrides, &bars_from_closes(&[3.0; 6]));
        assert_close(&flat.plots[0][5..], &[0.0]);
        assert_streams("kst", &[]);
    }

    /// Checks the Coppock Curve, its warmup and the flat case.
    #[test]
    fn coppock_weights_summed_rates_of_change() {
        // ROC(2) + ROC(1): -, -, 300 + 100, 200 + 50; WMA(2) = (400 + 2*250)/3.
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 6.0]);
        let overrides = [
            ("wma", 2.into()),
            ("long_roc", 2.into()),
            ("short_roc", 1.into()),
        ];
        let output = run("coppock", &overrides, &bars);
        assert_close(&output.plots[0], &[N, N, N, 300.0]);
        let flat = run("coppock", &overrides, &bars_from_closes(&[3.0; 4]));
        assert_close(&flat.plots[0], &[N, N, N, 0.0]);
        assert_streams("coppock", &[]);
    }

    /// Checks Bull Bear Power, its warmup and the zero-range case.
    #[test]
    fn bbp_sums_bull_and_bear_power() {
        // EMA(2) of closes 1, 2, 3, 2: -, 3/2, 5/2, 13/6. Highs 2, 3, 4, 4
        // and lows 0, 0, 1, 1 give (3 + 0 - 3), (4 + 1 - 5), (5 - 13/3).
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 2.0]);
        let output = run("bbp", &[("length", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, 0.0, 0.0, 2.0 / 3.0]);
        let flat = run("bbp", &[("length", 2.into())], &point_bars(&[4.0; 3]));
        assert_close(&flat.plots[0], &[N, 0.0, 0.0]);
        assert_streams("bbp", &[]);
    }

    /// Checks the Elder Force Index, its warmup, zero and missing volume.
    #[test]
    fn efi_smooths_volume_weighted_change() {
        // Volumes 100..103 times changes -, 1, 2, -1: -, 101, 204, -103.
        // EMA(2): seed 305/2, then 2/3 * -103 + 1/3 * 305/2 = -107/6.
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 3.0]);
        let output = run("efi", &[("length", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, N, 152.5, -107.0 / 6.0]);
        let mut quiet = bars.clone();
        quiet.iter_mut().for_each(|bar| bar.volume = 0.0);
        let zero = run("efi", &[("length", 2.into())], &quiet);
        assert_close(&zero.plots[0], &[N, N, 0.0, 0.0]);
        quiet.iter_mut().for_each(|bar| bar.volume = f64::NAN);
        let missing = run("efi", &[("length", 2.into())], &quiet);
        assert_close(&missing.plots[0], &[N; 4]);
        assert_streams("efi", &[]);
    }

    /// Checks Balance of Power on every bar and the zero-range case.
    #[test]
    fn bop_divides_body_by_range() {
        // Bodies 0, 1, 1, -1 over ranges 2, 3, 3, 3; there is no warmup.
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 2.0]);
        let output = run("bop", &[], &bars);
        assert_close(&output.plots[0], &[0.0, 1.0 / 3.0, 1.0 / 3.0, -1.0 / 3.0]);
        let flat = run("bop", &[], &point_bars(&[4.0; 2]));
        assert_close(&flat.plots[0], &[N, N]);
        assert_streams("bop", &[]);
    }

    /// Checks ATR under each smoothing, its warmup and the flat case.
    #[test]
    fn atr_smooths_true_range() {
        // True ranges 2 (first bar high - low), 3, 3, 3.
        let bars = bars_from_closes(&[1.0, 2.0, 3.0, 2.0]);
        let cases = [
            ("RMA", [N, 2.5, 2.75, 2.875]),
            ("SMA", [N, 2.5, 3.0, 3.0]),
            ("EMA", [N, 2.5, 17.0 / 6.0, 53.0 / 18.0]),
            ("WMA", [N, 8.0 / 3.0, 3.0, 3.0]),
        ];
        for (smoothing, expected) in cases {
            let overrides = [("length", 2.into()), ("smoothing", smoothing.into())];
            assert_close(&run("atr", &overrides, &bars).plots[0], &expected);
            assert_streams("atr", &overrides);
        }
        let flat = run("atr", &[("length", 2.into())], &point_bars(&[4.0; 3]));
        assert_close(&flat.plots[0], &[N, 0.0, 0.0]);
    }

    /// Checks historical volatility, its annualization by bar width, warmup
    /// and the flat case.
    #[test]
    fn hv_annualizes_log_return_deviation() {
        // Log returns -, 1, 2, 1; population stdev over 2 is 0.5.
        let e = std::f64::consts::E;
        let closes = [1.0, e, e.powi(3), e.powi(4)];
        let bars = bars_from_closes(&closes);
        let daily = 50.0 * 365.0_f64.sqrt();
        let output = run("hv", &[("length", 2.into())], &bars);
        assert_close(&output.plots[0], &[N, N, daily, daily]);
        let builtin = crate::by_id("hv").expect("registered built-in");
        let weekly = Context {
            interval_ms: 7 * DAY_MS,
            ..Context::default()
        };
        let output = crate::run_batch(builtin, &[("length", 2.into())], &weekly, &bars)
            .expect("valid test overrides");
        let expected = 50.0 * (365.0_f64 / 7.0).sqrt();
        assert_close(&output.plots[0], &[N, N, expected, expected]);
        let flat = run("hv", &[("length", 2.into())], &bars_from_closes(&[3.0; 4]));
        assert_close(&flat.plots[0], &[N, N, 0.0, 0.0]);
        assert_streams("hv", &[]);
    }

    /// Checks the standard deviation, its warmup and the flat case.
    #[test]
    fn stdev_is_the_population_deviation() {
        // Mean of 2, 4, 4, 4 is 3.5; squared deviations sum to 3, over 4.
        let bars = bars_from_closes(&[2.0, 4.0, 4.0, 4.0]);
        let output = run("stdev", &[("length", 4.into())], &bars);
        assert_close(&output.plots[0], &[N, N, N, 0.75_f64.sqrt()]);
        let flat = run(
            "stdev",
            &[("length", 3.into())],
            &bars_from_closes(&[0.1; 3]),
        );
        assert_close(&flat.plots[0], &[N, N, 0.0]);
        assert_streams("stdev", &[]);
    }
}
