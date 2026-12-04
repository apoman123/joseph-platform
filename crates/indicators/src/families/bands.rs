// SPDX-License-Identifier: AGPL-3.0-only
//! Bands and channels.
//!
//! Bollinger Bands and their %B and BandWidth derivatives, Keltner and
//! Donchian channels, and the percentage envelope.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/bands.rs (MIT).
//! Implementation written from the published definitions.

use super::ma::{Average, BASIS_AVERAGES};
use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, FillSpec, Format, Placement, Rgba, Spec, choice, flag, float, int, length, level,
    line, offset, palette, source,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::{Params, clone_checkpoint, ta};

/// Light-blue fill between upper and lower bands, `#2196F3` at 95 % transparency.
pub(super) const BAND: Rgba = Rgba::rgb(0x21, 0x96, 0xf3).with_alpha(13);

/// Teal of the %B line.
const PERCENT_B_TEAL: Rgba = Rgba::rgb(0x22, 0xab, 0x94);

/// Fill between the %B overbought and oversold levels, `#26A69A` at 90 % transparency.
const PERCENT_B_FILL: Rgba = Rgba::rgb(0x26, 0xa6, 0x9a).with_alpha(26);

/// Half-transparent gray of a middle level.
const MIDDLE_LEVEL: Rgba = palette::GRAY.with_alpha(128);

/// Band options of the Keltner Channels, in menu order.
const KELTNER_STYLES: &[&str] = &["Average True Range", "True Range", "Range"];

/// The series a Bollinger study reports.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BollingerOutput {
    /// Basis, upper and lower band.
    Bands,
    /// Position of the source between the bands, 0 at the lower and 1 at the upper.
    PercentB,
    /// Distance between the bands as a percentage of the basis.
    Bandwidth,
}

/// John Bollinger's bands: a basis average plus and minus a multiple of the
/// standard deviation of the source.
#[derive(Clone)]
struct Bollinger {
    /// Price source.
    source: PriceSource,
    /// Basis average.
    basis: Average,
    /// Population standard deviation of the source, as charting platforms
    /// compute it (divisor `length`, not `length - 1`).
    deviation: ta::Stdev,
    /// Deviation multiplier.
    mult: f64,
    /// Series reported.
    output: BollingerOutput,
}

impl Study for Bollinger {
    /// Returns the bands, %B or bandwidth including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let value = self.source.of(bar);
        let basis = self.basis.update(value, bar.volume);
        let width = self.mult * self.deviation.update(value);
        let (upper, lower) = (basis + width, basis - width);
        Step::of(match self.output {
            BollingerOutput::Bands => vec![basis, upper, lower],
            BollingerOutput::PercentB => vec![ta::safe_div(value - lower, upper - lower)],
            BollingerOutput::Bandwidth => vec![ta::safe_div(upper - lower, basis) * 100.0],
        })
    }

    clone_checkpoint!();
}

/// Returns a Bollinger study over `params` reporting `output` around `basis`.
fn bollinger(params: &Params, basis: Average, output: BollingerOutput) -> Box<dyn Study> {
    Box::new(Bollinger {
        source: params.source("source"),
        basis,
        deviation: ta::Stdev::new(params.len("length")),
        mult: params.float("mult"),
        output,
    })
}

/// Creates Bollinger Bands with the chosen basis average from `params`;
/// `context` is unused.
fn create_bb(params: &Params, _context: &Context) -> Box<dyn Study> {
    let basis = Average::basis(params.text("ma"), params.len("length"));
    bollinger(params, basis, BollingerOutput::Bands)
}

/// Creates Bollinger %B around a simple basis from `params`; `context` is unused.
fn create_bbpb(params: &Params, _context: &Context) -> Box<dyn Study> {
    let basis = Average::basis("SMA", params.len("length"));
    bollinger(params, basis, BollingerOutput::PercentB)
}

/// Creates Bollinger BandWidth around a simple basis from `params`;
/// `context` is unused.
fn create_bbw(params: &Params, _context: &Context) -> Box<dyn Study> {
    let basis = Average::basis("SMA", params.len("length"));
    bollinger(params, basis, BollingerOutput::Bandwidth)
}

/// Returns the length, source and StdDev inputs shared by the Bollinger studies.
fn bollinger_inputs() -> Vec<crate::spec::InputSpec> {
    vec![
        length(20),
        source("close"),
        float("mult", "StdDev", 2.0, 0.001, 50.0, 0.1),
    ]
}

/// Returns the Bollinger Bands declaration.
fn bb_spec() -> Spec {
    let mut inputs = bollinger_inputs();
    inputs.insert(1, choice("ma", "Basis MA Type", "SMA", BASIS_AVERAGES));
    inputs.push(offset());
    Spec {
        id: "bb",
        name: "Bollinger Bands",
        short_name: "BB",
        category: Category::Bands,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs,
        plots: vec![
            line("basis", "Basis", palette::BLUE).shifted_by("offset"),
            line("upper", "Upper", palette::RED).shifted_by("offset"),
            line("lower", "Lower", palette::GREEN).shifted_by("offset"),
        ],
        levels: Vec::new(),
        fills: vec![FillSpec::Plots {
            upper: 1,
            lower: 2,
            color: BAND,
        }],
    }
}

/// Returns the Bollinger Bands %B declaration.
fn bbpb_spec() -> Spec {
    Spec {
        id: "bbpb",
        name: "Bollinger Bands %B",
        short_name: "BB %B",
        category: Category::Bands,
        placement: Placement::Pane,
        format: Format::Fixed { precision: 2 },
        inputs: bollinger_inputs(),
        plots: vec![line("percent_b", "Bollinger Bands %B", PERCENT_B_TEAL)],
        levels: vec![
            level("Overbought", 1.0, palette::GRAY),
            level("Middle Band", 0.5, MIDDLE_LEVEL),
            level("Oversold", 0.0, palette::GRAY),
        ],
        fills: vec![FillSpec::Levels {
            upper: 0,
            lower: 2,
            color: PERCENT_B_FILL,
        }],
    }
}

/// Returns the Bollinger BandWidth declaration.
fn bbw_spec() -> Spec {
    Spec {
        id: "bbw",
        name: "Bollinger BandWidth",
        short_name: "BBW",
        category: Category::Bands,
        placement: Placement::Pane,
        format: Format::Fixed { precision: 2 },
        inputs: bollinger_inputs(),
        plots: vec![line("bandwidth", "Bollinger BandWidth", palette::BLUE)],
        levels: Vec::new(),
        fills: Vec::new(),
    }
}

/// The range measure a Keltner channel is built from.
#[derive(Clone, Debug)]
enum KeltnerRange {
    /// Wilder-smoothed true range over `atr_length` bars.
    AverageTrue(ta::Atr),
    /// The bar's true range; the first bar uses its high-low range.
    True(ta::TrueRange),
    /// Wilder-smoothed high-low range over `length` bars.
    HighLow(ta::Smooth),
}

/// Chester Keltner's channel as popularized by Linda Raschke: an average of
/// the source plus and minus a multiple of a range measure.
#[derive(Clone)]
struct Keltner {
    /// Price source.
    source: PriceSource,
    /// Basis average, simple or exponential.
    basis: Average,
    /// Range measure.
    range: KeltnerRange,
    /// Range multiplier.
    mult: f64,
}

impl Study for Keltner {
    /// Returns the upper band, basis and lower band including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let basis = self.basis.update(self.source.of(bar), bar.volume);
        let range = match &mut self.range {
            KeltnerRange::AverageTrue(atr) => atr.update(bar.high, bar.low, bar.close),
            KeltnerRange::True(range) => range.update(bar.high, bar.low, bar.close),
            KeltnerRange::HighLow(average) => average.update(bar.high - bar.low),
        };
        let width = range * self.mult;
        Step::of(vec![basis + width, basis, basis - width])
    }

    clone_checkpoint!();
}

/// Creates Keltner Channels from `params`; `context` is unused.
fn create_kc(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    let basis = if params.bool("exp") {
        Average::basis("EMA", len)
    } else {
        Average::basis("SMA", len)
    };
    let range = match params.text("style") {
        "True Range" => KeltnerRange::True(ta::TrueRange::default()),
        "Range" => KeltnerRange::HighLow(ta::Smooth::rma(len)),
        _ => KeltnerRange::AverageTrue(ta::Atr::new(params.len("atr_length"))),
    };
    Box::new(Keltner {
        source: params.source("source"),
        basis,
        range,
        mult: params.float("mult"),
    })
}

/// Returns the Keltner Channels declaration.
fn kc_spec() -> Spec {
    Spec {
        id: "kc",
        name: "Keltner Channels",
        short_name: "KC",
        category: Category::Bands,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs: vec![
            length(20),
            float("mult", "Multiplier", 2.0, 0.01, 50.0, 0.1),
            source("close"),
            flag("exp", "Use Exponential MA", true),
            choice("style", "Bands Style", "Average True Range", KELTNER_STYLES),
            int("atr_length", "ATR Length", 10, 1, 5000),
        ],
        plots: vec![
            line("upper", "Upper", palette::BLUE),
            line("basis", "Basis", palette::BLUE),
            line("lower", "Lower", palette::BLUE),
        ],
        levels: Vec::new(),
        fills: vec![FillSpec::Plots {
            upper: 0,
            lower: 2,
            color: BAND,
        }],
    }
}

/// Richard Donchian's channel: the highest high and lowest low of the last
/// `length` bars and their midpoint.
#[derive(Clone)]
struct Donchian {
    /// Rolling highest high.
    highest: ta::Extreme,
    /// Rolling lowest low.
    lowest: ta::Extreme,
}

impl Study for Donchian {
    /// Returns the basis, upper and lower channel including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let upper = self.highest.update(bar.high);
        let lower = self.lowest.update(bar.low);
        Step::of(vec![(upper + lower) / 2.0, upper, lower])
    }

    clone_checkpoint!();
}

/// Creates Donchian Channels from `params`; `context` is unused.
fn create_dc(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(Donchian {
        highest: ta::Extreme::highest(len),
        lowest: ta::Extreme::lowest(len),
    })
}

/// Returns the Donchian Channels declaration.
fn dc_spec() -> Spec {
    Spec {
        id: "dc",
        name: "Donchian Channels",
        short_name: "DC",
        category: Category::Bands,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs: vec![length(20), offset()],
        plots: vec![
            line("basis", "Basis", palette::ORANGE).shifted_by("offset"),
            line("upper", "Upper", palette::BLUE).shifted_by("offset"),
            line("lower", "Lower", palette::BLUE).shifted_by("offset"),
        ],
        levels: Vec::new(),
        fills: vec![FillSpec::Plots {
            upper: 1,
            lower: 2,
            color: BAND,
        }],
    }
}

/// A basis average with bands a fixed percentage above and below it.
#[derive(Clone)]
struct Envelope {
    /// Price source.
    source: PriceSource,
    /// Basis average, simple or exponential.
    basis: Average,
    /// Band distance as a fraction of the basis.
    fraction: f64,
}

impl Study for Envelope {
    /// Returns the basis, upper and lower band including `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let basis = self.basis.update(self.source.of(bar), bar.volume);
        Step::of(vec![
            basis,
            basis * (1.0 + self.fraction),
            basis * (1.0 - self.fraction),
        ])
    }

    clone_checkpoint!();
}

/// Creates an envelope from `params`; `context` is unused.
fn create_env(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    let basis = if params.bool("exp") {
        Average::basis("EMA", len)
    } else {
        Average::basis("SMA", len)
    };
    Box::new(Envelope {
        source: params.source("source"),
        basis,
        fraction: params.float("percent") / 100.0,
    })
}

/// Returns the Envelope declaration.
fn env_spec() -> Spec {
    Spec {
        id: "env",
        name: "Envelope",
        short_name: "Env",
        category: Category::Bands,
        placement: Placement::Overlay,
        format: Format::Price,
        inputs: vec![
            length(20),
            float("percent", "Percent", 10.0, 0.0, 100.0, 0.1),
            source("close"),
            flag("exp", "Exponential", false),
        ],
        plots: vec![
            line("basis", "Basis", palette::ORANGE),
            line("upper", "Upper", palette::BLUE),
            line("lower", "Lower", palette::BLUE),
        ],
        levels: Vec::new(),
        fills: vec![FillSpec::Plots {
            upper: 1,
            lower: 2,
            color: BAND,
        }],
    }
}

/// Returns the built-ins of this family.
pub(crate) fn builtins() -> Vec<Builtin> {
    vec![
        Builtin {
            spec: bb_spec(),
            create: create_bb,
        },
        Builtin {
            spec: bbpb_spec(),
            create: create_bbpb,
        },
        Builtin {
            spec: bbw_spec(),
            create: create_bbw,
        },
        Builtin {
            spec: kc_spec(),
            create: create_kc,
        },
        Builtin {
            spec: dc_spec(),
            create: create_dc,
        },
        Builtin {
            spec: env_spec(),
            create: create_env,
        },
    ]
}

#[cfg(test)]
mod tests {
    use crate::bar::Bar;
    use crate::families::testing::{
        assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };
    use crate::params::Value;

    /// The missing value, shortened for expected series.
    const NA: f64 = f64::NAN;

    /// Returns every plot of `id` run over bars closing at `closes` with `overrides`.
    fn plots(id: &str, overrides: &[(&str, Value)], closes: &[f64]) -> Vec<Vec<f64>> {
        run(id, overrides, &bars_from_closes(closes)).plots
    }

    /// Returns `count` bars whose open, high, low and close are all `price`.
    fn flat_bars(price: f64, count: i64) -> Vec<Bar> {
        (0..count)
            .map(|time| Bar::new(time, price, price, price, price, 100.0))
            .collect()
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

    /// Checks that the module registers exactly its six IDs.
    #[test]
    fn registers_exactly_the_bands() {
        let mut ids: Vec<_> = super::builtins().iter().map(|b| b.spec.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["bb", "bbpb", "bbw", "dc", "env", "kc"]);
    }

    /// Checks the bands, a non-simple basis, gaps and a flat series.
    #[test]
    fn bb_spreads_population_deviations_around_the_basis() {
        let length = [("length", 2.into())];
        // Basis (1 + 3) / 2 = 2 and population deviation 1, so 2 +- 2; then
        // basis 4 and deviation 1 for 3, 5.
        let out = plots("bb", &length, &[1.0, 3.0, 5.0]);
        assert_close(&out[0], &[NA, 2.0, 4.0]);
        assert_close(&out[1], &[NA, 4.0, 6.0]);
        assert_close(&out[2], &[NA, 0.0, 2.0]);
        // A Wilder basis is 0.5 * 5 + 0.5 * 2 = 3.5 on the third bar.
        let rma = [("length", 2.into()), ("ma", "SMMA (RMA)".into())];
        let out = plots("bb", &rma, &[1.0, 3.0, 5.0]);
        assert_close(&out[1], &[NA, 4.0, 5.5]);
        assert_close(&out[2], &[NA, 0.0, 1.5]);
        let gap = plots("bb", &length, &[1.0, 3.0, NA, 5.0, 7.0]);
        assert_close(&gap[1], &[NA, 4.0, NA, NA, 8.0]);
        let flat = run("bb", &length, &flat_bars(5.0, 3));
        assert_close(&flat.plots[1], &[NA, 5.0, 5.0]);
        assert_close(&flat.plots[2], &[NA, 5.0, 5.0]);
        for basis in ["SMA", "EMA", "SMMA (RMA)", "WMA", "VWMA"] {
            assert_incremental_matches_batch("bb", &[("ma", basis.into())], &wavy());
        }
    }

    /// Checks %B against hand-computed bands, gaps and zero band width.
    #[test]
    fn bbpb_locates_the_source_between_the_bands() {
        let length = [("length", 2.into())];
        // Bands 0..4 around 2 hold 3 at 0.75; bands 1.5..3.5 around 2.5 hold
        // 2 at 0.25.
        let out = plots("bbpb", &length, &[1.0, 3.0, 2.0]);
        assert_close(&out[0], &[NA, 0.75, 0.25]);
        let gap = plots("bbpb", &length, &[1.0, 3.0, NA, 2.0]);
        assert_close(&gap[0], &[NA, 0.75, NA, NA]);
        // Zero band width has no position.
        assert_close(&run("bbpb", &length, &flat_bars(5.0, 3)).plots[0], &[NA; 3]);
        assert_incremental_matches_batch("bbpb", &[], &wavy());
    }

    /// Checks BandWidth against hand-computed bands, a zero basis and a flat series.
    #[test]
    fn bbw_measures_band_width_against_the_basis() {
        let length = [("length", 2.into())];
        // (4 - 0) / 2 * 100 = 200 and (3.5 - 1.5) / 2.5 * 100 = 80.
        let out = plots("bbw", &length, &[1.0, 3.0, 2.0]);
        assert_close(&out[0], &[NA, 200.0, 80.0]);
        let gap = plots("bbw", &length, &[1.0, 3.0, NA, 2.0]);
        assert_close(&gap[0], &[NA, 200.0, NA, NA]);
        assert_close(
            &run("bbw", &length, &flat_bars(5.0, 3)).plots[0],
            &[NA, 0.0, 0.0],
        );
        // A zero basis has no relative width.
        assert_close(&plots("bbw", &length, &[-1.0, 1.0])[0], &[NA, NA]);
        assert_incremental_matches_batch("bbw", &[], &wavy());
    }

    /// Checks each Keltner range style, the simple basis, gaps and zero range.
    #[test]
    fn kc_spreads_a_range_around_the_basis() {
        // Bars 10 (H 11, L 9), 12 (H 13, L 9), 11 (H 13, L 10): true ranges
        // 2, 4, 3; ATR(2) seeds at 3 and stays 3; EMA(2) of the closes is 11.
        let closes = [10.0, 12.0, 11.0];
        let base = [
            ("length", 2.into()),
            ("atr_length", 2.into()),
            ("mult", 1.into()),
        ];
        let out = plots("kc", &base, &closes);
        assert_close(&out[0], &[NA, 14.0, 14.0]);
        assert_close(&out[1], &[NA, 11.0, 11.0]);
        assert_close(&out[2], &[NA, 8.0, 8.0]);
        let mut true_range = base.to_vec();
        true_range.push(("style", "True Range".into()));
        assert_close(&plots("kc", &true_range, &closes)[0], &[NA, 15.0, 14.0]);
        // Wilder average of high - low (2, 4, 3) over two bars: 3, then 3.
        let mut high_low = base.to_vec();
        high_low.push(("style", "Range".into()));
        assert_close(&plots("kc", &high_low, &closes)[2], &[NA, 8.0, 8.0]);
        // A simple basis averages 12 and 11 to 11.5 on the last bar.
        let mut simple = base.to_vec();
        simple.push(("exp", false.into()));
        assert_close(&plots("kc", &simple, &closes)[1], &[NA, 11.0, 11.5]);
        let gap = plots("kc", &base, &[10.0, 12.0, NA]);
        assert_close(&gap[1], &[NA, 11.0, NA]);
        let flat = run("kc", &base, &flat_bars(5.0, 3));
        assert_close(&flat.plots[0], &[NA, 5.0, 5.0]);
        assert_close(&flat.plots[2], &[NA, 5.0, 5.0]);
        for style in ["Average True Range", "True Range", "Range"] {
            assert_incremental_matches_batch("kc", &[("style", style.into())], &wavy());
        }
    }

    /// Checks the channel extremes, their midpoint, skipped gaps and a flat series.
    #[test]
    fn dc_tracks_the_highest_high_and_lowest_low() {
        let length = [("length", 2.into())];
        // Highs 11, 13, 13, 14 and lows 9, 9, 10, 10.
        let mut bars = bars_from_closes(&[10.0, 12.0, 11.0, 13.0]);
        let out = run("dc", &length, &bars);
        assert_close(&out.plots[0], &[NA, 11.0, 11.0, 12.0]);
        assert_close(&out.plots[1], &[NA, 13.0, 13.0, 14.0]);
        assert_close(&out.plots[2], &[NA, 9.0, 9.0, 10.0]);
        // Missing highs are skipped inside the window.
        bars[1].high = NA;
        assert_close(&run("dc", &length, &bars).plots[1], &[NA, 11.0, 13.0, 14.0]);
        let flat = run("dc", &length, &flat_bars(5.0, 3));
        assert_close(&flat.plots[0], &[NA, 5.0, 5.0]);
        assert_close(&flat.plots[1], &[NA, 5.0, 5.0]);
        assert_incremental_matches_batch("dc", &[], &wavy());
    }

    /// Checks the envelope's percentage bands, its EMA basis, gaps and a zero percent.
    #[test]
    fn env_offsets_the_basis_by_a_percentage() {
        let length = [("length", 2.into())];
        // Basis 2 then 4.5 with bands 10 % away.
        let out = plots("env", &length, &[1.0, 3.0, 6.0]);
        assert_close(&out[0], &[NA, 2.0, 4.5]);
        assert_close(&out[1], &[NA, 2.2, 4.95]);
        assert_close(&out[2], &[NA, 1.8, 4.05]);
        // EMA(2): seed 2, then (2 * 6 + 2) / 3 = 14 / 3.
        let exp = [("length", 2.into()), ("exp", true.into())];
        assert_close(
            &plots("env", &exp, &[1.0, 3.0, 6.0])[0],
            &[NA, 2.0, 14.0 / 3.0],
        );
        let gap = plots("env", &length, &[1.0, 3.0, NA, 6.0]);
        assert_close(&gap[1], &[NA, 2.2, NA, NA]);
        let zero = [("length", 2.into()), ("percent", 0.into())];
        let out = plots("env", &zero, &[1.0, 3.0]);
        assert_close(&out[1], &[NA, 2.0]);
        assert_close(&out[2], &[NA, 2.0]);
        assert_incremental_matches_batch("env", &[], &wavy());
        assert_incremental_matches_batch("env", &[("exp", true.into())], &wavy());
    }
}
