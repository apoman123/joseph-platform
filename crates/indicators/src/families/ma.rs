// SPDX-License-Identifier: AGPL-3.0-only
//! Moving averages.
//!
//! Single-line averages of a price source, the two-average crossovers and
//! the moving-average channel. The averages follow the usual charting
//! conventions: window averages stay missing until their window holds
//! `length` values, and exponential smoothers are seeded with the simple
//! average of their first `length` values.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/ma.rs (MIT).
//! Implementation written from the published definitions.

use super::bands::BAND;
use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, FillSpec, Format, Placement, PlotSpec, PlotStyle, Rgba, Spec, flag, float, int,
    length, line, offset, palette, source,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::ta::{self, NA, Window};
use crate::{Params, clone_checkpoint};

/// Green of the Double EMA line and of the long average of the crossovers.
const LEAF: Rgba = Rgba::rgb(0x43, 0xa0, 0x47);

/// Deep purple of the Smoothed Moving Average line.
const DEEP_PURPLE: Rgba = Rgba::rgb(0x67, 0x3a, 0xb7);

/// Basis averages offered by band studies, in menu order.
pub(super) const BASIS_AVERAGES: &[&str] = &["SMA", "EMA", "SMMA (RMA)", "WMA", "VWMA"];

/// Volume-weighted moving average: the average of price times volume
/// divided by the average volume, missing when the volume sums to zero.
#[derive(Clone, Debug)]
pub(super) struct Vwma {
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

    /// Consumes `value` traded with `volume` and returns the weighted mean, or missing.
    fn update(&mut self, value: f64, volume: f64) -> f64 {
        let weighted = self.weighted.update(value * volume);
        ta::safe_div(weighted, self.volume.update(volume))
    }
}

/// Alan Hull's moving average: a weighted average over `floor(sqrt(len))`
/// bars of twice the half-length weighted average minus the full one. The
/// half length and the square root are rounded down, as the charting-platform
/// built-in does.
#[derive(Clone, Debug)]
pub(super) struct Hull {
    /// Weighted average over half the length, rounded down.
    half: ta::Wma,
    /// Weighted average over the full length.
    full: ta::Wma,
    /// Final weighted average over the square root of the length.
    smooth: ta::Wma,
}

impl Hull {
    /// Returns a Hull average over `len` bars. Like the upstream registry, a
    /// length below two is raised to two so the half-length window exists.
    fn new(len: usize) -> Self {
        let len = len.max(2);
        Self {
            half: ta::Wma::new(len / 2),
            full: ta::Wma::new(len),
            smooth: ta::Wma::new(len.isqrt()),
        }
    }

    /// Consumes `value` and returns the Hull average, or missing.
    fn update(&mut self, value: f64) -> f64 {
        let half = self.half.update(value);
        let full = self.full.update(value);
        self.smooth.update(2.0 * half - full)
    }
}

/// Arnaud Legoux's moving average: Gaussian weights centred `offset` of the
/// way from the oldest to the newest value, with width `len / sigma`.
#[derive(Clone, Debug)]
pub(super) struct Alma {
    /// The last `len` values.
    window: Window,
    /// Weight of each window position, oldest first.
    weights: Vec<f64>,
    /// Sum of the weights.
    norm: f64,
}

impl Alma {
    /// Returns an ALMA over `len` bars centred at `offset` (0 oldest, 1
    /// newest) with shape `sigma`; `floor` rounds the centre down to a bar.
    fn new(len: usize, offset: f64, sigma: f64, floor: bool) -> Self {
        let len = len.max(1);
        let mut centre = offset * (len as f64 - 1.0);
        if floor {
            centre = centre.floor();
        }
        let width = len as f64 / sigma;
        let weights: Vec<f64> = (0..len)
            .map(|index| {
                let distance = index as f64 - centre;
                (-(distance * distance) / (2.0 * width * width)).exp()
            })
            .collect();
        Self {
            window: Window::new(len),
            norm: weights.iter().sum(),
            weights,
        }
    }

    /// Consumes `value` and returns the weighted mean, or missing.
    fn update(&mut self, value: f64) -> f64 {
        self.window.push(value);
        match self.window.complete() {
            Some(values) => {
                values
                    .zip(&self.weights)
                    .map(|(value, weight)| value * weight)
                    .sum::<f64>()
                    / self.norm
            }
            None => NA,
        }
    }
}

/// John McGinley's dynamic average, a smoother whose speed adapts to the
/// ratio of price to its previous value.
#[derive(Clone, Debug)]
pub(super) struct McGinley {
    /// Exponential average that supplies the first value, as in the
    /// charting-platform script the registry follows.
    seed: ta::Smooth,
    /// Previous output, or missing before seeding.
    previous: f64,
    /// Length constant `N` of the recurrence.
    len: f64,
}

impl McGinley {
    /// Returns a McGinley dynamic with constant `len`.
    fn new(len: usize) -> Self {
        Self {
            seed: ta::Smooth::ema(len),
            previous: NA,
            len: len as f64,
        }
    }

    /// Consumes `value` and returns `previous + (value - previous) / (N *
    /// (value / previous)^4)`, or the seed while there is no previous value.
    fn update(&mut self, value: f64) -> f64 {
        let seed = self.seed.update(value);
        self.previous = if self.previous.is_nan() {
            seed
        } else {
            let ratio = value / self.previous;
            self.previous + (value - self.previous) / (self.len * ratio.powi(4))
        };
        self.previous
    }
}

/// Perry Kaufman's adaptive moving average, which moves at a smoothing
/// constant between the fast and slow EMA constants chosen by the
/// efficiency ratio of the last `len` changes.
#[derive(Clone, Debug)]
pub(super) struct Kama {
    /// The last `len + 1` values.
    window: Window,
    /// Fast EMA constant `2 / (fast + 1)`.
    fast: f64,
    /// Slow EMA constant `2 / (slow + 1)`.
    slow: f64,
    /// Previous output, or missing before the window first fills.
    previous: f64,
}

impl Kama {
    /// Returns an adaptive average with efficiency window `len` and EMA
    /// lengths `fast` and `slow`.
    fn new(len: usize, fast: usize, slow: usize) -> Self {
        let constant = |len: usize| 2.0 / (len as f64 + 1.0);
        Self {
            window: Window::new(len + 1),
            fast: constant(fast),
            slow: constant(slow),
            previous: NA,
        }
    }

    /// Consumes `value` and returns the adaptive average. The first output is
    /// the price on the bar the window fills. As upstream does, a missing
    /// value is not added to the window and repeats the previous output.
    fn update(&mut self, value: f64) -> f64 {
        if !value.is_finite() {
            return self.previous;
        }
        self.window.push(value);
        if !self.window.is_full() {
            return NA;
        }
        let signal = (value - self.window.iter().next().unwrap_or(value)).abs();
        let noise: f64 = self
            .window
            .iter()
            .zip(self.window.iter().skip(1))
            .map(|(older, newer)| (newer - older).abs())
            .sum();
        let efficiency = if noise > 0.0 { signal / noise } else { 0.0 };
        let constant = (efficiency * (self.fast - self.slow) + self.slow).powi(2);
        self.previous = if self.previous.is_nan() {
            value
        } else {
            self.previous + constant * (value - self.previous)
        };
        self.previous
    }
}

/// Average weighted by a Hamming window, `0.54 - 0.46 cos(2 pi i / (n - 1))`.
#[derive(Clone, Debug)]
pub(super) struct Hamming {
    /// The last `weights.len()` present values.
    window: Window,
    /// Window weights, oldest first.
    weights: Vec<f64>,
    /// Sum of the weights.
    total: f64,
}

impl Hamming {
    /// Returns a Hamming-weighted average over `len` bars; one bar has weight one.
    fn new(len: usize) -> Self {
        let weights: Vec<f64> = if len <= 1 {
            vec![1.0]
        } else {
            let span = (len - 1) as f64;
            (0..len)
                .map(|index| 0.54 - 0.46 * (2.0 * std::f64::consts::PI * index as f64 / span).cos())
                .collect()
        };
        Self {
            window: Window::new(weights.len()),
            total: weights.iter().sum(),
            weights,
        }
    }

    /// Consumes `value` and returns the weighted mean, or missing. As
    /// upstream does, a missing value yields missing and is not added to the
    /// window, so the window spans the last present values.
    fn update(&mut self, value: f64) -> f64 {
        if !value.is_finite() {
            return NA;
        }
        self.window.push(value);
        match self.window.complete() {
            Some(values) => {
                values
                    .zip(&self.weights)
                    .map(|(value, weight)| value * weight)
                    .sum::<f64>()
                    / self.total
            }
            None => NA,
        }
    }
}

/// One streaming moving average of any supported kind.
#[derive(Clone, Debug)]
pub(super) enum Average {
    /// Simple moving average.
    Simple(ta::Sma),
    /// Exponential or Wilder smoothing.
    Smoothed(ta::Smooth),
    /// Linearly weighted moving average.
    Weighted(ta::Wma),
    /// Volume-weighted moving average.
    VolumeWeighted(Vwma),
    /// Hull moving average.
    Hull(Hull),
    /// Arnaud Legoux moving average.
    Legoux(Alma),
    /// Double EMA: an EMA and the EMA of that EMA.
    Double(ta::Smooth, ta::Smooth),
    /// Triple EMA: three chained EMAs.
    Triple(ta::Smooth, ta::Smooth, ta::Smooth),
    /// Least-squares regression value.
    LeastSquares(ta::Linreg),
    /// McGinley dynamic.
    McGinley(McGinley),
    /// Kaufman adaptive moving average.
    Kaufman(Kama),
    /// Hamming-window weighted average.
    Hamming(Hamming),
}

impl Average {
    /// Returns the basis average named `name` in [`BASIS_AVERAGES`] over
    /// `len` bars; an unknown name selects the simple average.
    pub(super) fn basis(name: &str, len: usize) -> Self {
        match name {
            "EMA" => Self::Smoothed(ta::Smooth::ema(len)),
            "SMMA (RMA)" => Self::Smoothed(ta::Smooth::rma(len)),
            "WMA" => Self::Weighted(ta::Wma::new(len)),
            "VWMA" => Self::VolumeWeighted(Vwma::new(len)),
            _ => Self::Simple(ta::Sma::new(len)),
        }
    }

    /// Consumes `value` traded with `volume` and returns the average, or
    /// missing; only the volume-weighted average reads `volume`.
    pub(super) fn update(&mut self, value: f64, volume: f64) -> f64 {
        match self {
            Self::Simple(average) => average.update(value),
            Self::Smoothed(average) => average.update(value),
            Self::Weighted(average) => average.update(value),
            Self::VolumeWeighted(average) => average.update(value, volume),
            Self::Hull(average) => average.update(value),
            Self::Legoux(average) => average.update(value),
            Self::Double(first, second) => {
                let once = first.update(value);
                let twice = second.update(once);
                2.0 * once - twice
            }
            Self::Triple(first, second, third) => {
                let once = first.update(value);
                let twice = second.update(once);
                let thrice = third.update(twice);
                3.0 * (once - twice) + thrice
            }
            Self::LeastSquares(average) => average.update(value),
            Self::McGinley(average) => average.update(value),
            Self::Kaufman(average) => average.update(value),
            Self::Hamming(average) => average.update(value),
        }
    }
}

/// Returns the declaration shared by single-line averages: `length` with
/// `default_length`, `source` and a drawing `offset`, plotting one line
/// titled `MA` in `color`.
fn single_line(
    id: &'static str,
    name: &'static str,
    short_name: &'static str,
    default_length: i64,
    color: Rgba,
) -> Spec {
    Spec {
        id,
        name,
        short_name,
        category: Category::MovingAverage,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs: vec![length(default_length), source("close"), offset()],
        plots: vec![line("ma", "MA", color).shifted_by("offset")],
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// One moving average of a price source.
#[derive(Clone)]
struct SingleAverage {
    /// Price source averaged.
    source: PriceSource,
    /// Streaming average.
    average: Average,
}

impl Study for SingleAverage {
    /// Returns the average of the source including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        Step::of(vec![self.average.update(self.source.of(bar), bar.volume)])
    }

    clone_checkpoint!();
}

/// Returns a study averaging the `source` input of `params` with `average`.
fn single(params: &Params, average: Average) -> Box<dyn Study> {
    Box::new(SingleAverage {
        source: params.source("source"),
        average,
    })
}

/// Creates a simple moving average from `params`; `context` is unused.
fn create_sma(params: &Params, _context: &Context) -> Box<dyn Study> {
    single(params, Average::Simple(ta::Sma::new(params.len("length"))))
}

/// Creates an exponential moving average from `params`; `context` is unused.
fn create_ema(params: &Params, _context: &Context) -> Box<dyn Study> {
    let average = ta::Smooth::ema(params.len("length"));
    single(params, Average::Smoothed(average))
}

/// Creates a weighted moving average from `params`; `context` is unused.
fn create_wma(params: &Params, _context: &Context) -> Box<dyn Study> {
    single(
        params,
        Average::Weighted(ta::Wma::new(params.len("length"))),
    )
}

/// Creates a volume-weighted moving average from `params`; `context` is unused.
fn create_vwma(params: &Params, _context: &Context) -> Box<dyn Study> {
    let average = Vwma::new(params.len("length"));
    single(params, Average::VolumeWeighted(average))
}

/// Creates a Hull moving average from `params`; `context` is unused.
fn create_hma(params: &Params, _context: &Context) -> Box<dyn Study> {
    single(params, Average::Hull(Hull::new(params.len("length"))))
}

/// Creates an Arnaud Legoux moving average from `params`; `context` is unused.
fn create_alma(params: &Params, _context: &Context) -> Box<dyn Study> {
    let average = Alma::new(
        params.len("length"),
        params.float("alma_offset"),
        params.float("sigma"),
        params.bool("floor"),
    );
    single(params, Average::Legoux(average))
}

/// Creates a double EMA from `params`; `context` is unused.
fn create_dema(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    single(
        params,
        Average::Double(ta::Smooth::ema(len), ta::Smooth::ema(len)),
    )
}

/// Creates a triple EMA from `params`; `context` is unused.
fn create_tema(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    single(
        params,
        Average::Triple(
            ta::Smooth::ema(len),
            ta::Smooth::ema(len),
            ta::Smooth::ema(len),
        ),
    )
}

/// Creates a smoothed (Wilder) moving average from `params`; `context` is unused.
fn create_smma(params: &Params, _context: &Context) -> Box<dyn Study> {
    let average = ta::Smooth::rma(params.len("length"));
    single(params, Average::Smoothed(average))
}

/// Creates a least-squares moving average from `params`; its `offset` input
/// shifts the regression point rather than the drawn line. `context` is unused.
fn create_lsma(params: &Params, _context: &Context) -> Box<dyn Study> {
    let average = ta::Linreg::new(params.len("length"), params.int("offset"));
    single(params, Average::LeastSquares(average))
}

/// Creates a McGinley dynamic from `params`; `context` is unused.
fn create_mcginley(params: &Params, _context: &Context) -> Box<dyn Study> {
    let average = McGinley::new(params.len("length"));
    single(params, Average::McGinley(average))
}

/// Creates a Kaufman adaptive moving average from `params`; `context` is unused.
fn create_kama(params: &Params, _context: &Context) -> Box<dyn Study> {
    let average = Kama::new(params.len("length"), params.len("fast"), params.len("slow"));
    single(params, Average::Kaufman(average))
}

/// Creates a Hamming-window moving average from `params`; `context` is unused.
fn create_hamming(params: &Params, _context: &Context) -> Box<dyn Study> {
    single(params, Average::Hamming(Hamming::new(params.len("length"))))
}

/// Returns the ALMA declaration, whose shape inputs follow `length`.
fn alma_spec() -> Spec {
    let mut spec = single_line(
        "alma",
        "Arnaud Legoux Moving Average",
        "ALMA",
        9,
        palette::BLUE,
    );
    spec.inputs.splice(
        1..1,
        [
            float("alma_offset", "Offset", 0.85, 0.0, 1.0, 0.01),
            float("sigma", "Sigma", 6.0, 0.1, 100.0, 0.1),
            flag("floor", "Floor", false),
        ],
    );
    spec
}

/// Returns the KAMA declaration, whose EMA lengths follow `length`.
fn kama_spec() -> Spec {
    let mut spec = single_line("kama", "Moving Average Adaptive", "KAMA", 10, palette::BLUE);
    spec.inputs.splice(
        1..1,
        [
            int("fast", "Fast length", 2, 1, 500),
            int("slow", "Slow length", 30, 1, 500),
        ],
    );
    spec
}

/// Returns the LSMA declaration; its `offset` is the regression offset, so
/// the line is drawn unshifted.
fn lsma_spec() -> Spec {
    let mut spec = single_line(
        "lsma",
        "Least Squares Moving Average",
        "LSMA",
        25,
        palette::BLUE,
    );
    spec.plots[0] = line("ma", "MA", palette::BLUE);
    spec
}

/// Simple averages of the highs and of the lows.
#[derive(Clone)]
struct MaChannel {
    /// Average of the highs.
    upper: ta::Sma,
    /// Average of the lows.
    lower: ta::Sma,
}

impl Study for MaChannel {
    /// Returns the averages of the highs and lows including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        Step::of(vec![
            self.upper.update(bar.high),
            self.lower.update(bar.low),
        ])
    }

    clone_checkpoint!();
}

/// Creates a moving-average channel from `params`; `context` is unused.
fn create_ma_channel(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(MaChannel {
        upper: ta::Sma::new(params.len("upper_len")),
        lower: ta::Sma::new(params.len("lower_len")),
    })
}

/// Returns the moving-average channel declaration: an average of the highs
/// and one of the lows, each with its own length and shift.
fn ma_channel_spec() -> Spec {
    Spec {
        id: "ma_channel",
        name: "Moving Average Channel",
        short_name: "MAC",
        category: Category::Bands,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs: vec![
            int("upper_len", "Upper length", 20, 1, 5000),
            int("lower_len", "Lower length", 20, 1, 5000),
            int("upper_offset", "Upper offset", 0, -500, 500),
            int("lower_offset", "Lower offset", 0, -500, 500),
        ],
        plots: vec![
            line("upper", "Upper", palette::BLUE).shifted_by("upper_offset"),
            line("lower", "Lower", palette::ORANGE).shifted_by("lower_offset"),
        ],
        levels: Vec::new(),
        fills: vec![FillSpec::Plots {
            upper: 0,
            lower: 1,
            color: BAND,
        }],
    }
}

/// A short and a long average of the close, marking the bars where they cross.
#[derive(Clone)]
struct Crossover {
    /// Short average.
    short: Average,
    /// Long average.
    long: Average,
    /// Short and long values on the previous bar.
    previous: (f64, f64),
}

impl Study for Crossover {
    /// Returns both averages including `bar`, and the short average when it
    /// crossed the long one on this bar.
    fn update(&mut self, bar: &Bar) -> Step {
        let current = (
            self.short.update(bar.close, bar.volume),
            self.long.update(bar.close, bar.volume),
        );
        let crossed =
            ta::crossed_over(self.previous, current) || ta::crossed_under(self.previous, current);
        self.previous = current;
        Step::of(vec![
            current.0,
            current.1,
            if crossed { current.0 } else { NA },
        ])
    }

    clone_checkpoint!();
}

/// Creates a simple-average crossover from `params`; `context` is unused.
fn create_ma_cross(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Crossover {
        short: Average::Simple(ta::Sma::new(params.len("short"))),
        long: Average::Simple(ta::Sma::new(params.len("long"))),
        previous: (NA, NA),
    })
}

/// Creates an exponential-average crossover from `params`; `context` is unused.
fn create_ema_cross(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(Crossover {
        short: Average::Smoothed(ta::Smooth::ema(params.len("short"))),
        long: Average::Smoothed(ta::Smooth::ema(params.len("long"))),
        previous: (NA, NA),
    })
}

/// Returns a crossover declaration `id` named `name` with default lengths
/// `short` and `long`.
fn cross_spec(id: &'static str, name: &'static str, short: i64, long: i64) -> Spec {
    Spec {
        id,
        name,
        short_name: name,
        category: Category::MovingAverage,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs: vec![
            int("short", "Short MA length", short, 1, 5000),
            int("long", "Long MA length", long, 1, 5000),
        ],
        plots: vec![
            line("short_ma", "Short MA", palette::ORANGE),
            line("long_ma", "Long MA", LEAF),
            PlotSpec {
                style: PlotStyle::Circles,
                width: 4,
                ..line("cross", "Cross", palette::BLUE)
            },
        ],
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// Returns the built-ins of this family.
pub(crate) fn builtins() -> Vec<Builtin> {
    /// Pairs a declaration with its study factory.
    fn builtin(spec: Spec, create: fn(&Params, &Context) -> Box<dyn Study>) -> Builtin {
        Builtin { spec, create }
    }
    let blue = palette::BLUE;
    vec![
        builtin(
            single_line("sma", "Moving Average Simple", "SMA", 9, blue),
            create_sma,
        ),
        builtin(
            single_line("ema", "Moving Average Exponential", "EMA", 9, blue),
            create_ema,
        ),
        builtin(
            single_line("wma", "Moving Average Weighted", "WMA", 9, blue),
            create_wma,
        ),
        builtin(
            single_line("vwma", "Volume Weighted Moving Average", "VWMA", 20, blue),
            create_vwma,
        ),
        builtin(
            single_line("hma", "Hull Moving Average", "HMA", 9, blue),
            create_hma,
        ),
        builtin(alma_spec(), create_alma),
        builtin(
            single_line("dema", "Double EMA", "DEMA", 9, LEAF),
            create_dema,
        ),
        builtin(
            single_line("tema", "Triple EMA", "TEMA", 9, blue),
            create_tema,
        ),
        builtin(
            single_line("smma", "Smoothed Moving Average", "SMMA", 7, DEEP_PURPLE),
            create_smma,
        ),
        builtin(lsma_spec(), create_lsma),
        builtin(
            single_line("mcginley", "McGinley Dynamic", "McGinley Dynamic", 14, blue),
            create_mcginley,
        ),
        builtin(kama_spec(), create_kama),
        builtin(
            single_line("hamming", "Moving Average Hamming", "Hamming MA", 10, blue),
            create_hamming,
        ),
        builtin(ma_channel_spec(), create_ma_channel),
        builtin(cross_spec("ma_cross", "MA Cross", 9, 21), create_ma_cross),
        builtin(
            cross_spec("ema_cross", "EMA Cross", 9, 26),
            create_ema_cross,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use crate::bar::Bar;
    use crate::families::testing::{
        assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };
    use crate::params::Value;
    use crate::spec::PlotOffset;

    /// The missing value, shortened for expected series.
    const NA: f64 = f64::NAN;

    /// Returns plot `plot` of `id` run over bars closing at `closes` with `overrides`.
    fn plot(id: &str, overrides: &[(&str, Value)], closes: &[f64], plot: usize) -> Vec<f64> {
        run(id, overrides, &bars_from_closes(closes)).plots[plot].clone()
    }

    /// Returns 60 bars of a drifting wave for streaming comparisons.
    fn wavy() -> Vec<Bar> {
        let closes: Vec<f64> = (0..60)
            .map(|index| {
                let x = index as f64;
                100.0 + 5.0 * (x * 0.4).sin() + 0.1 * x
            })
            .collect();
        bars_from_closes(&closes)
    }

    /// Checks that the module registers exactly its sixteen IDs.
    #[test]
    fn registers_exactly_the_moving_averages() {
        let mut ids: Vec<_> = super::builtins().iter().map(|b| b.spec.id).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            [
                "alma",
                "dema",
                "ema",
                "ema_cross",
                "hamming",
                "hma",
                "kama",
                "lsma",
                "ma_channel",
                "ma_cross",
                "mcginley",
                "sma",
                "smma",
                "tema",
                "vwma",
                "wma",
            ]
        );
    }

    /// Checks the simple average's values, source selection, warmup, gaps
    /// and flat input, and its shared single-line declaration.
    #[test]
    fn sma_averages_the_selected_source() {
        let spec = &crate::by_id("sma").expect("registered").spec;
        assert_eq!((spec.plots[0].id, spec.plots[0].title), ("ma", "MA"));
        assert_eq!(spec.plots[0].offset, PlotOffset::Input("offset"));
        let length = [("length", 3.into())];
        assert_close(
            &plot("sma", &length, &[1.0, 2.0, 3.0, 4.0], 0),
            &[NA, NA, 2.0, 3.0],
        );
        let highs = [("length", 2.into()), ("source", "high".into())];
        // `bars_from_closes` sets each high one above the body.
        assert_close(
            &plot("sma", &highs, &[1.0, 2.0, 3.0, 4.0], 0),
            &[NA, 2.5, 3.5, 4.5],
        );
        let two = [("length", 2.into())];
        let gap = plot("sma", &two, &[1.0, 2.0, NA, 4.0, 5.0], 0);
        assert_close(&gap, &[NA, 1.5, NA, NA, 4.5]);
        assert_close(&plot("sma", &two, &[5.0; 3], 0), &[NA, 5.0, 5.0]);
        assert_incremental_matches_batch("sma", &length, &wavy());
    }

    /// Checks the EMA's SMA seed, recurrence, re-seeding after a gap and flat input.
    #[test]
    fn ema_seeds_with_the_simple_average() {
        let length = [("length", 3.into())];
        // Seed (2 + 4 + 6) / 3 = 4, then 0.5 * 8 + 0.5 * 4 = 6.
        assert_close(
            &plot("ema", &length, &[2.0, 4.0, 6.0, 8.0], 0),
            &[NA, NA, 4.0, 6.0],
        );
        // A gap clears the average; it re-seeds once three values follow it.
        let gap = plot("ema", &length, &[2.0, 4.0, 6.0, NA, 8.0, 10.0, 12.0], 0);
        assert_close(&gap, &[NA, NA, 4.0, NA, NA, NA, 10.0]);
        assert_close(&plot("ema", &length, &[7.0; 4], 0), &[NA, NA, 7.0, 7.0]);
        assert_incremental_matches_batch("ema", &length, &wavy());
    }

    /// Checks the linear weights, gap propagation and flat input of the WMA.
    #[test]
    fn wma_weights_the_newest_value_most() {
        let length = [("length", 3.into())];
        // (1 * 1 + 2 * 2 + 3 * 3) / 6 and (1 * 2 + 2 * 3 + 3 * 4) / 6.
        let out = plot("wma", &length, &[1.0, 2.0, 3.0, 4.0], 0);
        assert_close(&out, &[NA, NA, 14.0 / 6.0, 20.0 / 6.0]);
        let two = [("length", 2.into())];
        let gap = plot("wma", &two, &[1.0, 2.0, NA, 3.0, 4.0], 0);
        // (1 + 2 * 2) / 3, then missing until two values follow the gap.
        assert_close(&gap, &[NA, 5.0 / 3.0, NA, NA, 11.0 / 3.0]);
        assert_close(&plot("wma", &length, &[3.0; 3], 0), &[NA, NA, 3.0]);
        assert_incremental_matches_batch("wma", &length, &wavy());
    }

    /// Checks the volume weighting, missing and zero volume.
    #[test]
    fn vwma_weights_prices_by_volume() {
        let length = [("length", 2.into())];
        // Volumes are 100, 101, 102, 103: (1 * 100 + 2 * 101) / 201, ...
        let closes = [1.0, 2.0, 3.0, 4.0];
        let out = plot("vwma", &length, &closes, 0);
        assert_close(&out, &[NA, 302.0 / 201.0, 508.0 / 203.0, 718.0 / 205.0]);
        let mut bars = bars_from_closes(&closes);
        bars[1].volume = NA;
        assert_close(
            &run("vwma", &length, &bars).plots[0],
            &[NA, NA, NA, 718.0 / 205.0],
        );
        for bar in &mut bars {
            bar.volume = 0.0;
        }
        assert_close(&run("vwma", &length, &bars).plots[0], &[NA; 4]);
        assert_incremental_matches_batch("vwma", &length, &wavy());
    }

    /// Checks the Hull average's zero lag on a line, gaps, flat input and
    /// the raised minimum length.
    #[test]
    fn hma_tracks_a_line_without_lag() {
        let length = [("length", 4.into())];
        // On v = t + 1: WMA(2) = v - 1/3 and WMA(4) = v - 1, so the raw series
        // is v + 1/3 and its WMA(2) is exactly v.
        let line: Vec<f64> = (1..=6).map(f64::from).collect();
        assert_close(&plot("hma", &length, &line, 0), &[NA, NA, NA, NA, 5.0, 6.0]);
        let mut gap: Vec<f64> = (1..=9).map(f64::from).collect();
        gap[2] = NA;
        let expected = [NA, NA, NA, NA, NA, NA, NA, 8.0, 9.0];
        assert_close(&plot("hma", &length, &gap, 0), &expected);
        assert_close(&plot("hma", &length, &[2.0; 5], 0), &[NA, NA, NA, NA, 2.0]);
        // Length 1 runs as 2: WMA(1) = v, WMA(2) = v - 1/3, final WMA(1).
        let one = plot("hma", &[("length", 1.into())], &[1.0, 2.0, 3.0], 0);
        assert_close(&one, &[NA, 2.0 + 1.0 / 3.0, 3.0 + 1.0 / 3.0]);
        assert_incremental_matches_batch("hma", &[("length", 9.into())], &wavy());
    }

    /// Checks ALMA's Gaussian weights with and without a floored centre.
    #[test]
    fn alma_weights_around_the_offset() {
        let length = [("length", 3.into())];
        // Centre 0.85 * 2 = 1.7 and width 3 / 6 = 0.5, so weight i is
        // exp(-(i - 1.7)^2 / 0.5): about 0.0031, 0.3753 and 0.8353, and the
        // average of 1, 2, 3 is about 2.6857.
        let weights = [-5.78_f64, -0.98, -0.18].map(f64::exp);
        let expected =
            (weights[0] + 2.0 * weights[1] + 3.0 * weights[2]) / weights.iter().sum::<f64>();
        assert_close(
            &plot("alma", &length, &[1.0, 2.0, 3.0], 0),
            &[NA, NA, expected],
        );
        assert!((expected - 2.6857).abs() < 1e-4);
        // Flooring puts the centre on the middle bar: symmetric weights
        // exp(-2), 1, exp(-2) give the middle value on a line.
        let floored = [("length", 3.into()), ("floor", true.into())];
        assert_close(&plot("alma", &floored, &[1.0, 2.0, 3.0], 0), &[NA, NA, 2.0]);
        let gap = [1.0, 2.0, NA, 4.0, 5.0, 6.0];
        assert_close(&plot("alma", &floored, &gap, 0), &[NA, NA, NA, NA, NA, 5.0]);
        assert_close(&plot("alma", &length, &[4.0; 3], 0), &[NA, NA, 4.0]);
        assert_incremental_matches_batch("alma", &[], &wavy());
    }

    /// Checks that DEMA removes the EMA's lag on a line and re-seeds after a gap.
    #[test]
    fn dema_cancels_lag_on_a_line() {
        let length = [("length", 2.into())];
        // EMA(2) of 1..5 is v - 0.5 from bar 1; its EMA is v - 1 from bar 2,
        // so 2 * (v - 0.5) - (v - 1) = v.
        let out = plot("dema", &length, &[1.0, 2.0, 3.0, 4.0, 5.0], 0);
        assert_close(&out, &[NA, NA, 3.0, 4.0, 5.0]);
        let mut gap: Vec<f64> = (1..=11).map(f64::from).collect();
        gap[5] = NA;
        let expected = [NA, NA, 3.0, 4.0, 5.0, NA, NA, NA, 9.0, 10.0, 11.0];
        assert_close(&plot("dema", &length, &gap, 0), &expected);
        assert_close(&plot("dema", &length, &[6.0; 4], 0), &[NA, NA, 6.0, 6.0]);
        assert_incremental_matches_batch("dema", &[], &wavy());
    }

    /// Checks that TEMA removes the EMA's lag on a line and re-seeds after a gap.
    #[test]
    fn tema_cancels_lag_on_a_line() {
        let length = [("length", 2.into())];
        // The three EMA(2) lags are 0.5, 1 and 1.5: 3 * 0.5 + (v - 1.5) = v.
        let line: Vec<f64> = (1..=6).map(f64::from).collect();
        let out = plot("tema", &length, &line, 0);
        assert_close(&out, &[NA, NA, NA, 4.0, 5.0, 6.0]);
        let mut gap: Vec<f64> = (1..=11).map(f64::from).collect();
        gap[5] = NA;
        let expected = [NA, NA, NA, 4.0, 5.0, NA, NA, NA, NA, 10.0, 11.0];
        assert_close(&plot("tema", &length, &gap, 0), &expected);
        assert_close(&plot("tema", &length, &[6.0; 4], 0), &[NA, NA, NA, 6.0]);
        assert_incremental_matches_batch("tema", &[], &wavy());
    }

    /// Checks Wilder smoothing of the SMMA, its re-seeding and flat input.
    #[test]
    fn smma_uses_wilder_smoothing() {
        let length = [("length", 3.into())];
        // Seed 4, then 4 + (8 - 4) / 3.
        let out = plot("smma", &length, &[2.0, 4.0, 6.0, 8.0], 0);
        assert_close(&out, &[NA, NA, 4.0, 16.0 / 3.0]);
        let gap = plot("smma", &length, &[2.0, 4.0, 6.0, NA, 8.0, 10.0, 12.0], 0);
        assert_close(&gap, &[NA, NA, 4.0, NA, NA, NA, 10.0]);
        assert_close(&plot("smma", &length, &[1.0; 3], 0), &[NA, NA, 1.0]);
        assert_incremental_matches_batch("smma", &[], &wavy());
    }

    /// Checks the regression endpoint, the regression offset and that the
    /// offset does not shift the drawn line.
    #[test]
    fn lsma_evaluates_the_regression_line() {
        let spec = &crate::by_id("lsma").expect("registered").spec;
        assert_eq!(spec.plots[0].offset, PlotOffset::None);
        let length = [("length", 3.into())];
        // Least squares through (0, 1), (1, 2), (2, 6): slope 2.5, intercept
        // 0.5, so 5.5 at x = 2 and 3.0 one bar back.
        assert_close(&plot("lsma", &length, &[1.0, 2.0, 6.0], 0), &[NA, NA, 5.5]);
        let back = [("length", 3.into()), ("offset", 1.into())];
        assert_close(&plot("lsma", &back, &[1.0, 2.0, 6.0], 0), &[NA, NA, 3.0]);
        let gap = plot("lsma", &length, &[1.0, 2.0, NA, 4.0, 5.0, 6.0], 0);
        assert_close(&gap, &[NA, NA, NA, NA, NA, 6.0]);
        assert_close(&plot("lsma", &length, &[2.0; 3], 0), &[NA, NA, 2.0]);
        assert_incremental_matches_batch("lsma", &[], &wavy());
    }

    /// Checks the McGinley recurrence, its EMA seed and re-seeding after a gap.
    #[test]
    fn mcginley_adapts_to_the_price_ratio() {
        let length = [("length", 2.into())];
        // Seed EMA(2) = 3, then 3 + (8 - 3) / (2 * (8 / 3)^4) = 3 + 405 / 8192.
        let out = plot("mcginley", &length, &[2.0, 4.0, 8.0], 0);
        assert_close(&out, &[NA, 3.0, 3.0 + 405.0 / 8192.0]);
        // The gap clears both the dynamic and its seed EMA, which re-seeds at
        // 9; then 9 + 3 / (2 * (12 / 9)^4) = 9 + 243 / 512.
        let gap = plot("mcginley", &length, &[2.0, 4.0, NA, 8.0, 10.0, 12.0], 0);
        assert_close(&gap, &[NA, 3.0, NA, NA, 9.0, 9.0 + 243.0 / 512.0]);
        assert_close(
            &plot("mcginley", &length, &[5.0; 4], 0),
            &[NA, 5.0, 5.0, 5.0],
        );
        assert_incremental_matches_batch("mcginley", &[], &wavy());
    }

    /// Checks KAMA's seed, efficiency ratio, gap holding and flat input.
    #[test]
    fn kama_moves_with_the_efficiency_ratio() {
        let length = [("length", 2.into())];
        // The window of three fills at 3, which seeds the average. Then
        // 3, 2 after 2, 3 has net move 0, so the slow constant (2 / 31)^2
        // applies: 3 + (2 - 3) * 4 / 961.
        let out = plot("kama", &length, &[1.0, 2.0, 3.0, 2.0], 0);
        assert_close(&out, &[NA, NA, 3.0, 3.0 - 4.0 / 961.0]);
        // A missing value repeats the last output and is not added.
        let gap = plot("kama", &length, &[1.0, 2.0, 3.0, NA, 2.0], 0);
        assert_close(&gap, &[NA, NA, 3.0, 3.0, 3.0 - 4.0 / 961.0]);
        let early = plot("kama", &length, &[NA, 1.0, 2.0, 3.0], 0);
        assert_close(&early, &[NA, NA, NA, 3.0]);
        // A trend of efficiency one moves at the fast constant (2 / 3)^2.
        let trend = plot("kama", &length, &[1.0, 2.0, 3.0, 4.0], 0);
        assert_close(&trend, &[NA, NA, 3.0, 3.0 + 4.0 / 9.0]);
        assert_close(&plot("kama", &length, &[5.0; 4], 0), &[NA, NA, 5.0, 5.0]);
        assert_incremental_matches_batch("kama", &[], &wavy());
    }

    /// Checks the Hamming weights, gap skipping, flat input and length one.
    #[test]
    fn hamming_weights_the_window_centre() {
        let length = [("length", 3.into())];
        // Weights 0.08, 1.0, 0.08: (0.08 + 2 + 0.32) / 1.16.
        let out = plot("hamming", &length, &[1.0, 2.0, 4.0], 0);
        assert_close(&out, &[NA, NA, 2.4 / 1.16]);
        // A missing value is skipped: the window holds the last present values.
        let gap = plot("hamming", &length, &[1.0, NA, 2.0, 4.0], 0);
        assert_close(&gap, &[NA, NA, NA, 2.4 / 1.16]);
        assert_close(&plot("hamming", &length, &[9.0; 3], 0), &[NA, NA, 9.0]);
        let one = plot("hamming", &[("length", 1.into())], &[1.0, 2.0], 0);
        assert_close(&one, &[1.0, 2.0]);
        assert_incremental_matches_batch("hamming", &[], &wavy());
    }

    /// Checks the channel's separate high and low averages and their shifts.
    #[test]
    fn ma_channel_averages_highs_and_lows() {
        let spec = &crate::by_id("ma_channel").expect("registered").spec;
        assert_eq!(spec.plots[1].offset, PlotOffset::Input("lower_offset"));
        let lengths = [("upper_len", 2.into()), ("lower_len", 3.into())];
        // Highs 11, 13, 13, 14 and lows 9, 9, 10, 10.
        let mut bars = bars_from_closes(&[10.0, 12.0, 11.0, 13.0]);
        let out = run("ma_channel", &lengths, &bars);
        assert_close(&out.plots[0], &[NA, 12.0, 13.0, 13.5]);
        assert_close(&out.plots[1], &[NA, NA, 28.0 / 3.0, 29.0 / 3.0]);
        bars[1].high = NA;
        assert_close(
            &run("ma_channel", &lengths, &bars).plots[0],
            &[NA, NA, NA, 13.5],
        );
        let flat: Vec<Bar> = (0..3)
            .map(|t| Bar::new(t, 5.0, 5.0, 5.0, 5.0, 1.0))
            .collect();
        let out = run("ma_channel", &lengths, &flat);
        assert_close(&out.plots[0], &[NA, 5.0, 5.0]);
        assert_close(&out.plots[1], &[NA, NA, 5.0]);
        assert_incremental_matches_batch("ma_channel", &lengths, &wavy());
    }

    /// Checks the simple-average crossover in both directions, gaps and
    /// that flat averages never cross.
    #[test]
    fn ma_cross_marks_crossings() {
        let lengths = [("short", 1.into()), ("long", 2.into())];
        let bars = bars_from_closes(&[3.0, 2.0, 1.0, 2.0, 3.0]);
        let out = run("ma_cross", &lengths, &bars);
        assert_close(&out.plots[0], &[3.0, 2.0, 1.0, 2.0, 3.0]);
        assert_close(&out.plots[1], &[NA, 2.5, 1.5, 1.5, 2.5]);
        // 2 rises above 1.5 after 1 sat below 1.5.
        assert_close(&out.plots[2], &[NA, NA, NA, 2.0, NA]);
        let down = plot("ma_cross", &lengths, &[1.0, 2.0, 3.0, 2.0, 1.0], 2);
        assert_close(&down, &[NA, NA, NA, 2.0, NA]);
        let gap = run(
            "ma_cross",
            &lengths,
            &bars_from_closes(&[3.0, 2.0, NA, 2.0, 3.0]),
        );
        assert_close(&gap.plots[1], &[NA, 2.5, NA, NA, 2.5]);
        assert_close(&gap.plots[2], &[NA; 5]);
        assert_close(&plot("ma_cross", &lengths, &[4.0; 4], 2), &[NA; 4]);
        assert_incremental_matches_batch("ma_cross", &[], &wavy());
    }

    /// Checks the exponential crossover's values and its crossing bar.
    #[test]
    fn ema_cross_marks_crossings() {
        let lengths = [("short", 1.into()), ("long", 2.into())];
        let out = run(
            "ema_cross",
            &lengths,
            &bars_from_closes(&[3.0, 2.0, 1.0, 2.0, 3.0]),
        );
        // EMA(2): seed 2.5, then (2 * 1 + 2.5) / 3 = 1.5, (2 * 2 + 1.5) / 3 and
        // (2 * 3 + 5.5 / 3) / 3.
        let long = [NA, 2.5, 1.5, 5.5 / 3.0, 2.0 + 5.5 / 9.0];
        assert_close(&out.plots[1], &long);
        assert_close(&out.plots[2], &[NA, NA, NA, 2.0, NA]);
        let gap = run(
            "ema_cross",
            &lengths,
            &bars_from_closes(&[3.0, NA, 1.0, 2.0]),
        );
        assert_close(&gap.plots[2], &[NA; 4]);
        assert_close(&plot("ema_cross", &lengths, &[4.0; 4], 2), &[NA; 4]);
        assert_incremental_matches_batch("ema_cross", &[], &wavy());
    }
}
