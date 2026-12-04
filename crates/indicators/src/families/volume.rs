// SPDX-License-Identifier: AGPL-3.0-only
//! Volume studies: Volume, On Balance Volume, Money Flow Index, Chaikin
//! Money Flow, Accumulation/Distribution, Ease of Movement, Price Volume
//! Trend and the Volume Oscillator.
//!
//! Missing volume (`NaN`, from sources that publish none) follows the
//! charting-platform rules the rest of the crate uses. Cumulative studies
//! (Accumulation/Distribution, On Balance Volume and Price Volume Trend)
//! treat a bar without volume as contributing nothing, so they start at zero
//! and carry their total across such bars. Windowed studies (Money Flow
//! Index, Chaikin Money Flow, Ease of Movement, the Volume moving average and
//! the Volume Oscillator) are missing while a bar without volume is in their
//! window, and smoothers restart their seed after it. The Volume plot itself
//! is missing on such bars.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/volume.rs (MIT).
//! Implementation written from the published definitions.

use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, FillSpec, Format, InputSpec, LevelSpec, Placement, PlotSpec, PlotStyle, Rgba, Spec,
    flag, int, length, level, line, palette, source,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::{Params, clone_checkpoint, ta};

/// Alpha of a color at 50% transparency, as charting platforms round it.
const HALF_ALPHA: u8 = 128;
/// Alpha of a color at 90% transparency, as charting platforms round it.
const FAINT_ALPHA: u8 = 26;
/// Leaf green used by money-flow lines.
const LEAF: Rgba = Rgba::rgb(0x43, 0xa0, 0x47);
/// Olive used by the Accumulation/Distribution line.
const OLIVE: Rgba = Rgba::rgb(0x99, 0x99, 0x15);
/// Volume column color on bars that did not fall.
const GROWING: Rgba = palette::GREEN.with_alpha(HALF_ALPHA);
/// Volume column color on bars that fell.
const FALLING: Rgba = palette::RED.with_alpha(HALF_ALPHA);

/// Returns a volume study declaration in its own pane, with no levels or fills.
fn pane(
    id: &'static str,
    name: &'static str,
    short_name: &'static str,
    format: Format,
    inputs: Vec<InputSpec>,
    plots: Vec<PlotSpec>,
) -> Spec {
    Spec {
        id,
        name,
        short_name,
        category: Category::Volume,
        placement: Placement::Pane,
        format,
        inputs,
        plots,
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// Running total in which a missing value adds nothing.
#[derive(Clone, Debug, Default)]
struct Cumulative {
    /// Sum of every non-missing value so far.
    total: f64,
}

impl Cumulative {
    /// Adds `value`, or nothing when it is missing, and returns the total.
    fn update(&mut self, value: f64) -> f64 {
        self.total += ta::nz(value, 0.0);
        self.total
    }
}

/// Returns the money flow volume of `bar`: its close location value,
/// `((close - low) - (high - close)) / (high - low)`, times its volume.
///
/// A bar with no range has a close location value of zero, so it adds no
/// flow even when its volume is missing.
fn money_flow_volume(bar: &Bar) -> f64 {
    let range = bar.high - bar.low;
    if range == 0.0 {
        0.0
    } else {
        ((bar.close - bar.low) - (bar.high - bar.close)) / range * bar.volume
    }
}

/// Volume columns colored by direction, with an optional moving average.
#[derive(Clone)]
struct VolumeColumns {
    /// Color by the previous close instead of the bar's own open.
    by_previous_close: bool,
    /// Close of the previous bar, or missing on the first bar.
    last_close: f64,
    /// Simple average of volume.
    average: ta::Sma,
}

impl Study for VolumeColumns {
    /// Returns the volume of `bar`, colored by its direction, and its average.
    fn update(&mut self, bar: &Bar) -> Step {
        // A comparison with the missing first previous close is false, so the
        // first bar counts as growing.
        let falling = if self.by_previous_close {
            self.last_close > bar.close
        } else {
            bar.open > bar.close
        };
        self.last_close = bar.close;
        Step {
            fill_colors: Vec::new(),
            values: vec![bar.volume, self.average.update(bar.volume)],
            colors: vec![Some(if falling { FALLING } else { GROWING }), None],
        }
    }

    clone_checkpoint!();
}

/// Creates the Volume study from `params`; `context` is unused.
fn create_volume(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(VolumeColumns {
        by_previous_close: params.bool("prev_close"),
        last_close: ta::NA,
        average: ta::Sma::new(params.len("ma_length")),
    })
}

/// On Balance Volume: volume added on rises and subtracted on falls.
#[derive(Clone)]
struct OnBalanceVolume {
    /// Price source whose change sets the sign.
    source: PriceSource,
    /// One-bar change of the source.
    change: ta::Change,
    /// Running signed volume.
    total: Cumulative,
}

impl Study for OnBalanceVolume {
    /// Returns the running total after adding the signed volume of `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let change = self.change.update(self.source.of(bar));
        let sign = if change > 0.0 {
            1.0
        } else if change < 0.0 {
            -1.0
        } else if change == 0.0 {
            0.0
        } else {
            ta::NA
        };
        Step::of(vec![self.total.update(sign * bar.volume)])
    }

    clone_checkpoint!();
}

/// Creates On Balance Volume from `params`; `context` is unused.
fn create_obv(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(OnBalanceVolume {
        source: params.source("source"),
        change: ta::Change::new(1),
        total: Cumulative::default(),
    })
}

/// Money Flow Index: a volume-weighted RSI of the typical price.
#[derive(Clone)]
struct MoneyFlowIndex {
    /// One-bar change of the typical price.
    change: ta::Change,
    /// Rolling money flow of rising bars.
    positive: ta::Sum,
    /// Rolling money flow of falling bars.
    negative: ta::Sum,
}

impl Study for MoneyFlowIndex {
    /// Returns `100 - 100 / (1 + positive / negative)` over the window ending at `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let typical = PriceSource::Hlc3.of(bar);
        let change = self.change.update(typical);
        // Charting platforms test `change <= 0` and `change >= 0`, which are
        // false for the first bar's missing change, so that bar's flow counts
        // as both positive and negative.
        let rising = change.is_nan() || change > 0.0;
        let falling = change.is_nan() || change < 0.0;
        let positive = self
            .positive
            .update(bar.volume * if rising { typical } else { 0.0 });
        let negative = self
            .negative
            .update(bar.volume * if falling { typical } else { 0.0 });
        // No negative flow gives 100; no flow at all gives a missing value.
        Step::of(vec![100.0 - 100.0 / (1.0 + positive / negative)])
    }

    clone_checkpoint!();
}

/// Creates the Money Flow Index from `params`; `context` is unused.
fn create_mfi(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(MoneyFlowIndex {
        change: ta::Change::new(1),
        positive: ta::Sum::new(len),
        negative: ta::Sum::new(len),
    })
}

/// Chaikin Money Flow: windowed money flow volume over windowed volume.
#[derive(Clone)]
struct ChaikinMoneyFlow {
    /// Rolling money flow volume.
    flow: ta::Sum,
    /// Rolling volume.
    volume: ta::Sum,
}

impl Study for ChaikinMoneyFlow {
    /// Returns the money flow ratio over the window ending at `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let flow = self.flow.update(money_flow_volume(bar));
        let volume = self.volume.update(bar.volume);
        Step::of(vec![ta::safe_div(flow, volume)])
    }

    clone_checkpoint!();
}

/// Creates Chaikin Money Flow from `params`; `context` is unused.
fn create_cmf(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(ChaikinMoneyFlow {
        flow: ta::Sum::new(len),
        volume: ta::Sum::new(len),
    })
}

/// Accumulation/Distribution: the running total of money flow volume.
#[derive(Clone, Default)]
struct AccumulationDistribution {
    /// Running money flow volume.
    total: Cumulative,
}

impl Study for AccumulationDistribution {
    /// Returns the running total after adding the money flow volume of `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        Step::of(vec![self.total.update(money_flow_volume(bar))])
    }

    clone_checkpoint!();
}

/// Creates Accumulation/Distribution; `params` and `context` are unused.
fn create_ad(_params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(AccumulationDistribution::default())
}

/// Ease of Movement: midpoint move per unit of volume and range, averaged.
#[derive(Clone)]
struct EaseOfMovement {
    /// One-bar change of the high-low midpoint.
    change: ta::Change,
    /// Simple average of the raw ease of movement.
    average: ta::Sma,
    /// Scale applied to volume so values are readable.
    divisor: f64,
}

impl Study for EaseOfMovement {
    /// Returns the average of `divisor * change(hl2) * (high - low) / volume`
    /// over the window ending at `bar`; zero volume makes the raw value missing.
    fn update(&mut self, bar: &Bar) -> Step {
        let change = self.change.update(PriceSource::Hl2.of(bar));
        let raw = ta::safe_div(self.divisor * change * (bar.high - bar.low), bar.volume);
        Step::of(vec![self.average.update(raw)])
    }

    clone_checkpoint!();
}

/// Creates Ease of Movement from `params`; `context` is unused.
fn create_eom(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(EaseOfMovement {
        change: ta::Change::new(1),
        average: ta::Sma::new(params.len("length")),
        divisor: params.float("divisor"),
    })
}

/// Price Volume Trend: volume weighted by the close's relative change, summed.
#[derive(Clone)]
struct PriceVolumeTrend {
    /// Close of the previous bar, or missing on the first bar.
    previous: f64,
    /// Running weighted volume.
    total: Cumulative,
}

impl Study for PriceVolumeTrend {
    /// Returns the running total after adding
    /// `(close - previous) / previous * volume` for `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let weighted = ta::safe_div(bar.close - self.previous, self.previous) * bar.volume;
        self.previous = bar.close;
        Step::of(vec![self.total.update(weighted)])
    }

    clone_checkpoint!();
}

/// Creates Price Volume Trend; `params` and `context` are unused.
fn create_pvt(_params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(PriceVolumeTrend {
        previous: ta::NA,
        total: Cumulative::default(),
    })
}

/// Volume Oscillator: percentage gap between a short and a long volume EMA.
#[derive(Clone)]
struct VolumeOscillator {
    /// Short exponential average of volume.
    short: ta::Smooth,
    /// Long exponential average of volume.
    long: ta::Smooth,
}

impl Study for VolumeOscillator {
    /// Returns `100 * (short - long) / long` after consuming the volume of `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let short = self.short.update(bar.volume);
        let long = self.long.update(bar.volume);
        Step::of(vec![100.0 * ta::safe_div(short - long, long)])
    }

    clone_checkpoint!();
}

/// Creates the Volume Oscillator from `params`; `context` is unused.
fn create_vosc(params: &Params, _context: &Context) -> Box<dyn Study> {
    Box::new(VolumeOscillator {
        short: ta::Smooth::ema(params.len("short")),
        long: ta::Smooth::ema(params.len("long")),
    })
}

/// Returns the dashed 80, 50 and 20 bands of the Money Flow Index with the
/// fill between the outer two.
fn mfi_bands() -> (Vec<LevelSpec>, Vec<FillSpec>) {
    (
        vec![
            level("Upper Band", 80.0, palette::GRAY),
            level("Middle Band", 50.0, palette::GRAY.with_alpha(HALF_ALPHA)),
            level("Lower Band", 20.0, palette::GRAY),
        ],
        vec![FillSpec::Levels {
            upper: 0,
            lower: 2,
            color: palette::PURPLE.with_alpha(FAINT_ALPHA),
        }],
    )
}

/// Returns the built-ins of this family.
pub(crate) fn builtins() -> Vec<Builtin> {
    // Charting platforms overlay volume in the bottom of the price pane; this
    // crate has no such placement, so Volume gets its own pane.
    let volume = pane(
        "volume",
        "Volume",
        "Vol",
        Format::Volume,
        vec![
            flag("prev_close", "Color based on previous close", false),
            int("ma_length", "MA Length", 20, 1, 5000),
        ],
        vec![
            PlotSpec {
                style: PlotStyle::Columns,
                ..line("volume", "Volume", GROWING)
            },
            line("volume_ma", "Volume MA", palette::BLUE).hidden(),
        ],
    );
    let mut mfi = pane(
        "mfi",
        "Money Flow Index",
        "MFI",
        Format::Fixed { precision: 2 },
        vec![length(14)],
        vec![line("mf", "MF", palette::PURPLE)],
    );
    (mfi.levels, mfi.fills) = mfi_bands();
    let mut cmf = pane(
        "cmf",
        "Chaikin Money Flow",
        "CMF",
        Format::Fixed { precision: 3 },
        vec![length(20)],
        vec![line("mf", "MF", LEAF)],
    );
    cmf.levels = vec![level("Zero", 0.0, palette::GRAY)];
    let mut vosc = pane(
        "vosc",
        "Volume Oscillator",
        "Volume Osc",
        Format::Fixed { precision: 2 },
        vec![
            int("short", "Short Length", 5, 1, 5000),
            int("long", "Long Length", 10, 1, 5000),
        ],
        vec![line("vosc", "Volume Osc", palette::BLUE)],
    );
    vosc.levels = vec![level(
        "Zero Line",
        0.0,
        palette::GRAY.with_alpha(HALF_ALPHA),
    )];
    let eom = pane(
        "eom",
        "Ease of Movement",
        "EOM",
        Format::Fixed { precision: 4 },
        vec![
            length(14),
            int("divisor", "Divisor", 10_000, 1, 1_000_000_000),
        ],
        vec![line("eom", "EOM", LEAF)],
    );
    vec![
        Builtin {
            spec: volume,
            create: create_volume,
        },
        Builtin {
            spec: pane(
                "obv",
                "On Balance Volume",
                "OBV",
                Format::Volume,
                vec![source("close")],
                vec![line("obv", "OnBalanceVolume", palette::BLUE)],
            ),
            create: create_obv,
        },
        Builtin {
            spec: mfi,
            create: create_mfi,
        },
        Builtin {
            spec: cmf,
            create: create_cmf,
        },
        Builtin {
            spec: pane(
                "ad",
                "Accumulation/Distribution",
                "Accum/Dist",
                Format::Volume,
                Vec::new(),
                vec![line("ad", "Accumulation/Distribution", OLIVE)],
            ),
            create: create_ad,
        },
        Builtin {
            spec: eom,
            create: create_eom,
        },
        Builtin {
            spec: pane(
                "pvt",
                "Price Volume Trend",
                "PVT",
                Format::Volume,
                Vec::new(),
                vec![line("pvt", "PVT", palette::BLUE)],
            ),
            create: create_pvt,
        },
        Builtin {
            spec: vosc,
            create: create_vosc,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::{FALLING, GROWING, builtins};
    use crate::bar::Bar;
    use crate::families::testing::{
        MINUTE_MS, assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };
    use crate::ta::NA;

    /// Returns one-minute bars from `(open, high, low, close, volume)` tuples.
    fn bars(ohlcv: &[(f64, f64, f64, f64, f64)]) -> Vec<Bar> {
        ohlcv
            .iter()
            .enumerate()
            .map(|(index, &(open, high, low, close, volume))| {
                Bar::new(index as i64 * MINUTE_MS, open, high, low, close, volume)
            })
            .collect()
    }

    /// Returns bars with each of `closes` as open, high, low and close, and
    /// the matching entry of `volumes` as volume.
    fn flat_bars(closes: &[f64], volumes: &[f64]) -> Vec<Bar> {
        let tuples: Vec<_> = closes
            .iter()
            .zip(volumes)
            .map(|(&close, &volume)| (close, close, close, close, volume))
            .collect();
        bars(&tuples)
    }

    /// Checks that this module registers exactly the eight volume studies.
    #[test]
    fn registers_exactly_the_volume_family() {
        let mut ids: Vec<_> = builtins().iter().map(|builtin| builtin.spec.id).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            ["ad", "cmf", "eom", "mfi", "obv", "pvt", "volume", "vosc"]
        );
    }

    /// Checks Volume values, colors, its hidden average and missing volume.
    #[test]
    fn volume_colors_columns_by_direction() {
        // Open/close: 10->12 up, 12->11 down, 11->11 flat, 11->13 up.
        let rows = bars(&[
            (10.0, 12.0, 10.0, 12.0, 100.0),
            (12.0, 12.0, 11.0, 11.0, 200.0),
            (11.0, 11.0, 11.0, 11.0, 0.0),
            (11.0, 13.0, 11.0, 13.0, NA),
        ]);
        let output = run("volume", &[("ma_length", 2.into())], &rows);
        assert_close(&output.plots[0], &[100.0, 200.0, 0.0, NA]);
        // MA(2): (100+200)/2 = 150, (200+0)/2 = 100, then missing volume.
        assert_close(&output.plots[1], &[NA, 150.0, 100.0, NA]);
        let colors: Vec<_> = output.colors[0]
            .iter()
            .map(|color| color.unwrap())
            .collect();
        assert_eq!(colors, [GROWING, FALLING, GROWING, GROWING]);
        assert!(!crate::by_id("volume").unwrap().spec.plots[1].visible);
        // By previous close: the first bar has none, 11 < 12 falls, 11 = 11
        // does not, 13 > 11 does not.
        let previous = run("volume", &[("prev_close", true.into())], &rows);
        let colors: Vec<_> = previous.colors[0].iter().map(|c| c.unwrap()).collect();
        assert_eq!(colors, [GROWING, FALLING, GROWING, GROWING]);
        assert_incremental_matches_batch(
            "volume",
            &[("ma_length", 3.into())],
            &bars_from_closes(&[1.0, 3.0, 2.0, 2.0, 5.0, 4.0]),
        );
    }

    /// Checks On Balance Volume signs, its zero start and missing volume.
    #[test]
    fn obv_signs_volume_by_the_close_change() {
        // Changes: none, +1, 0, -2, +3 (volume missing).
        // Running total: 0, +200 = 200, 200, -400 = -200, -200.
        let rows = flat_bars(
            &[10.0, 11.0, 11.0, 9.0, 12.0],
            &[100.0, 200.0, 300.0, 400.0, NA],
        );
        assert_close(
            &run("obv", &[], &rows).plots[0],
            &[0.0, 200.0, 200.0, -200.0, -200.0],
        );
        let flat = flat_bars(&[5.0; 4], &[10.0; 4]);
        assert_close(&run("obv", &[], &flat).plots[0], &[0.0; 4]);
        assert_incremental_matches_batch("obv", &[], &bars_from_closes(&[1.0, 3.0, 2.0, 2.0, 5.0]));
    }

    /// Checks the Money Flow Index against hand-computed flows.
    #[test]
    fn mfi_weights_typical_price_by_volume() {
        // Typical prices 10, 12, 11, 11, 11 with volumes 100, 100, 200, 50, 50.
        // Flows: 1000 (first bar counts both ways), +1200, -2200, 0, 0.
        // Length 2:
        //   bar 1: positive 2200, negative 1000 -> 100 - 100 / 3.2 = 68.75
        //   bar 2: positive 1200, negative 2200 -> 100 - 100 * 22 / 34 = 600 / 17
        //   bar 3: positive 0, negative 2200 -> 0
        //   bar 4: no flow -> missing
        let rows = bars(&[
            (10.0, 11.0, 9.0, 10.0, 100.0),
            (12.0, 13.0, 11.0, 12.0, 100.0),
            (11.0, 12.0, 10.0, 11.0, 200.0),
            (11.0, 12.0, 10.0, 11.0, 50.0),
            (11.0, 12.0, 10.0, 11.0, 50.0),
        ]);
        assert_close(
            &run("mfi", &[("length", 2.into())], &rows).plots[0],
            &[NA, 68.75, 600.0 / 17.0, 0.0, NA],
        );
        // Only rising flow gives 100; missing volume blanks its window.
        let rising = flat_bars(&[1.0, 2.0, 3.0, 4.0], &[10.0, 10.0, NA, 10.0]);
        assert_close(
            &run("mfi", &[("length", 1.into())], &rising).plots[0],
            &[50.0, 100.0, NA, 100.0],
        );
        assert_incremental_matches_batch(
            "mfi",
            &[("length", 3.into())],
            &bars_from_closes(&[1.0, 3.0, 2.0, 2.0, 5.0, 4.0]),
        );
    }

    /// Checks Chaikin Money Flow ratios, zero range and zero volume.
    #[test]
    fn cmf_divides_windowed_flow_by_volume() {
        // Close location values: 0, 1, -1/3, 0 (no range) -> flows 0, 50, -10, 0.
        // Length 2: 50/150 = 1/3, 40/80 = 0.5, -10/50 = -0.2, then missing volume.
        let rows = bars(&[
            (9.0, 10.0, 8.0, 9.0, 100.0),
            (10.0, 12.0, 10.0, 12.0, 50.0),
            (12.0, 12.0, 9.0, 10.0, 30.0),
            (11.0, 11.0, 11.0, 11.0, 20.0),
            (11.0, 12.0, 10.0, 12.0, NA),
        ]);
        assert_close(
            &run("cmf", &[("length", 2.into())], &rows).plots[0],
            &[NA, 1.0 / 3.0, 0.5, -0.2, NA],
        );
        let silent = flat_bars(&[5.0; 3], &[0.0; 3]);
        assert_close(
            &run("cmf", &[("length", 2.into())], &silent).plots[0],
            &[NA; 3],
        );
        assert_incremental_matches_batch(
            "cmf",
            &[("length", 3.into())],
            &bars_from_closes(&[1.0, 3.0, 2.0, 2.0, 5.0, 4.0]),
        );
    }

    /// Checks Accumulation/Distribution totals, zero range and missing volume.
    #[test]
    fn ad_accumulates_money_flow_volume() {
        // Flows 0, 50, -10, 0 (no range), missing volume adds nothing.
        // Running total: 0, 50, 40, 40, 40.
        let rows = bars(&[
            (9.0, 10.0, 8.0, 9.0, 100.0),
            (10.0, 12.0, 10.0, 12.0, 50.0),
            (12.0, 12.0, 9.0, 10.0, 30.0),
            (11.0, 11.0, 11.0, 11.0, 20.0),
            (11.0, 12.0, 10.0, 12.0, NA),
        ]);
        assert_close(
            &run("ad", &[], &rows).plots[0],
            &[0.0, 50.0, 40.0, 40.0, 40.0],
        );
        // A source without volume yields a flat zero line.
        let silent = bars(&[(1.0, 2.0, 0.0, 2.0, NA), (2.0, 3.0, 1.0, 1.0, NA)]);
        assert_close(&run("ad", &[], &silent).plots[0], &[0.0, 0.0]);
        assert_incremental_matches_batch("ad", &[], &bars_from_closes(&[1.0, 3.0, 2.0, 2.0, 5.0]));
    }

    /// Checks Ease of Movement against hand-computed values.
    #[test]
    fn eom_scales_midpoint_moves_by_box_ratio() {
        // Midpoints 9, 11, 11, 10, 11, 11; ranges 2, 2, 4, 4, 2, 0.
        // Raw: none, 1e4*2*2/2000 = 20, 0, zero volume -> missing,
        //      1e4*1*2/1000 = 20, zero range -> 0.
        // Length 2 average: -, -, 10, -, -, 10.
        let rows = bars(&[
            (9.0, 10.0, 8.0, 9.0, 1000.0),
            (11.0, 12.0, 10.0, 11.0, 2000.0),
            (11.0, 13.0, 9.0, 11.0, 4000.0),
            (10.0, 12.0, 8.0, 10.0, 0.0),
            (11.0, 12.0, 10.0, 11.0, 1000.0),
            (11.0, 11.0, 11.0, 11.0, 500.0),
        ]);
        assert_close(
            &run("eom", &[("length", 2.into())], &rows).plots[0],
            &[NA, NA, 10.0, NA, NA, 10.0],
        );
        let missing = bars(&[(1.0, 2.0, 0.0, 1.0, NA), (2.0, 3.0, 1.0, 2.0, NA)]);
        assert_close(
            &run("eom", &[("length", 1.into())], &missing).plots[0],
            &[NA, NA],
        );
        assert_incremental_matches_batch(
            "eom",
            &[("length", 3.into())],
            &bars_from_closes(&[1.0, 3.0, 2.0, 2.0, 5.0, 4.0]),
        );
    }

    /// Checks Price Volume Trend totals, a zero previous close and missing volume.
    #[test]
    fn pvt_accumulates_relative_change_times_volume() {
        // Closes 10, 12, 9, 9 with volumes 100, 50, 40, 30:
        // 0, +2/10*50 = 10, -3/12*40 = -10, 0 -> totals 0, 10, 0, 0.
        // Then a missing volume adds nothing.
        let rows = flat_bars(
            &[10.0, 12.0, 9.0, 9.0, 18.0],
            &[100.0, 50.0, 40.0, 30.0, NA],
        );
        assert_close(
            &run("pvt", &[], &rows).plots[0],
            &[0.0, 10.0, 0.0, 0.0, 0.0],
        );
        // A zero previous close has no relative change.
        let from_zero = flat_bars(&[0.0, 5.0, 10.0], &[10.0, 10.0, 10.0]);
        assert_close(&run("pvt", &[], &from_zero).plots[0], &[0.0, 0.0, 10.0]);
        assert_incremental_matches_batch("pvt", &[], &bars_from_closes(&[1.0, 3.0, 2.0, 2.0, 5.0]));
    }

    /// Checks the Volume Oscillator against hand-computed averages.
    #[test]
    fn vosc_compares_short_and_long_volume_averages() {
        // Volumes 10, 20, 30, 40.
        // EMA(2), alpha 2/3: seed 15, then 2/3*30 + 1/3*15 = 25, 2/3*40 + 1/3*25 = 35.
        // EMA(3), alpha 1/2: seed 20, then 40/2 + 20/2 = 30.
        // Oscillator: 100*(25-20)/20 = 25, 100*(35-30)/30 = 50/3.
        let rows = flat_bars(&[1.0; 4], &[10.0, 20.0, 30.0, 40.0]);
        let overrides = [("short", 2.into()), ("long", 3.into())];
        assert_close(
            &run("vosc", &overrides, &rows).plots[0],
            &[NA, NA, 25.0, 50.0 / 3.0],
        );
        // Flat volume is 0; zero volume divides by zero; missing volume reseeds.
        let flat = flat_bars(&[1.0; 3], &[7.0; 3]);
        assert_close(&run("vosc", &overrides, &flat).plots[0], &[NA, NA, 0.0]);
        let silent = flat_bars(&[1.0; 3], &[0.0; 3]);
        assert_close(&run("vosc", &overrides, &silent).plots[0], &[NA; 3]);
        let gap = flat_bars(&[1.0; 4], &[7.0, 7.0, 7.0, NA]);
        assert_close(&run("vosc", &overrides, &gap).plots[0], &[NA, NA, 0.0, NA]);
        assert_incremental_matches_batch(
            "vosc",
            &overrides,
            &bars_from_closes(&[1.0, 3.0, 2.0, 2.0, 5.0, 4.0]),
        );
    }
}
