// SPDX-License-Identifier: AGPL-3.0-only
//! Averages: Moving Average Ribbon and Median with ATR bands.
//!
//! Specification: OpenTern v0.3.15 crates/series/src/builtins/wave2.rs (MIT).
//! Implementation written from the published definitions.

use super::{hex, spec, transparent};
use crate::bar::{Bar, PriceSource};
use crate::spec::{
    Category, FillSpec, Placement, PlotSpec, Rgba, Spec, choice, float, int, line, palette, source,
};
use crate::study::{Builtin, Context, Step, Study};
use crate::{Params, clone_checkpoint, ta};

/// Moving-average types offered by the ribbon, in menu order.
const MA_TYPES: &[&str] = &["SMA", "EMA", "SMMA (RMA)", "WMA", "VWMA"];

/// Volume-weighted moving average: the average of price times volume over
/// the average volume.
#[derive(Clone)]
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

    /// Consumes `value` traded with `volume` and returns the average, or
    /// missing while the window fills or when it traded no volume.
    fn update(&mut self, value: f64, volume: f64) -> f64 {
        let weighted = self.weighted.update(value * volume);
        ta::safe_div(weighted, self.volume.update(volume))
    }
}

/// One moving average of a selectable type.
#[derive(Clone)]
enum Average {
    /// Simple average.
    Simple(ta::Sma),
    /// Exponential or Wilder average.
    Smooth(ta::Smooth),
    /// Linearly weighted average.
    Weighted(ta::Wma),
    /// Volume-weighted average.
    Volume(Vwma),
}

impl Average {
    /// Returns the average named `kind` (one of [`MA_TYPES`]) over `len`
    /// bars; unknown names fall back to the simple average.
    fn named(kind: &str, len: usize) -> Self {
        match kind {
            "EMA" => Self::Smooth(ta::Smooth::ema(len)),
            "SMMA (RMA)" => Self::Smooth(ta::Smooth::rma(len)),
            "WMA" => Self::Weighted(ta::Wma::new(len)),
            "VWMA" => Self::Volume(Vwma::new(len)),
            _ => Self::Simple(ta::Sma::new(len)),
        }
    }

    /// Consumes `value` traded with `volume` and returns the average.
    fn update(&mut self, value: f64, volume: f64) -> f64 {
        match self {
            Self::Simple(average) => average.update(value),
            Self::Smooth(average) => average.update(value),
            Self::Weighted(average) => average.update(value),
            Self::Volume(average) => average.update(value, volume),
        }
    }
}

/// Moving Average Ribbon: four averages of one type and source.
#[derive(Clone)]
struct Ribbon {
    /// Price source averaged.
    source: PriceSource,
    /// The four averages, in plot order.
    averages: Vec<Average>,
}

impl Study for Ribbon {
    /// Returns each average after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        let value = self.source.of(bar);
        Step::of(
            self.averages
                .iter_mut()
                .map(|average| average.update(value, bar.volume))
                .collect(),
        )
    }

    clone_checkpoint!();
}

/// Creates a Moving Average Ribbon from `params`; `context` is unused.
fn create_ma_ribbon(params: &Params, _context: &Context) -> Box<dyn Study> {
    let kind = params.text("type");
    Box::new(Ribbon {
        source: params.source("source"),
        averages: ["len1", "len2", "len3", "len4"]
            .into_iter()
            .map(|id| Average::named(kind, params.len(id)))
            .collect(),
    })
}

/// Returns the nearest-rank median (the 50th percentile) of the newest
/// `len` values of `window`, ignoring missing values, or missing while
/// fewer than `len` values have been seen or all are missing.
///
/// With an even count the lower middle value is taken, as the nearest-rank
/// method defines.
fn nearest_rank_median(window: &ta::Window, len: usize) -> f64 {
    if window.len() < len {
        return ta::NA;
    }
    let mut values: Vec<f64> = (0..len)
        .map(|back| window.get(back))
        .filter(|value| !value.is_nan())
        .collect();
    if values.is_empty() {
        return ta::NA;
    }
    values.sort_by(f64::total_cmp);
    let rank = values.len().div_ceil(2);
    values[rank - 1]
}

/// Color of the median and its bands while the median is above its EMA.
const MEDIAN_UP: Rgba = palette::GREEN;
/// Color of the median and its bands otherwise.
const MEDIAN_DOWN: Rgba = palette::RED;

/// Median: the rolling median of a source with bands an ATR multiple away,
/// colored by whether the median is above its EMA.
#[derive(Clone)]
struct Median {
    /// Price source.
    source: PriceSource,
    /// Recent source values.
    window: ta::Window,
    /// Median length.
    len: usize,
    /// Average true range.
    atr: ta::Atr,
    /// ATR multiple.
    multiplier: f64,
    /// EMA of the median over the median length.
    ema: ta::Smooth,
}

impl Study for Median {
    /// Returns the upper band, median, lower band and median EMA after `bar`.
    fn update(&mut self, bar: &Bar) -> Step {
        self.window.push(self.source.of(bar));
        let median = nearest_rank_median(&self.window, self.len);
        let width = self.multiplier * self.atr.update(bar.high, bar.low, bar.close);
        let ema = self.ema.update(median);
        let trend = if median > ema { MEDIAN_UP } else { MEDIAN_DOWN };
        let color = Some(trend);
        Step {
            fill_colors: vec![Some(transparent(trend, 90))],
            values: vec![median + width, median, median - width, ema],
            colors: vec![color, color, color, None],
        }
    }

    clone_checkpoint!();
}

/// Creates a Median study from `params`; `context` is unused.
fn create_median(params: &Params, _context: &Context) -> Box<dyn Study> {
    let len = params.len("length");
    Box::new(Median {
        source: params.source("source"),
        window: ta::Window::new(len),
        len,
        atr: ta::Atr::new(params.len("atr_length")),
        multiplier: params.float("mult"),
        ema: ta::Smooth::ema(len),
    })
}

/// Returns the built-ins of this module.
pub(super) fn builtins() -> Vec<Builtin> {
    vec![
        Builtin {
            spec: spec(
                "ma_ribbon",
                "Moving Average Ribbon",
                "MA Ribbon",
                Category::MovingAverage,
                Placement::Overlay,
                vec![
                    choice("type", "MA Type", "SMA", MA_TYPES),
                    source("close"),
                    int("len1", "MA #1 Length", 20, 1, 5000),
                    int("len2", "MA #2 Length", 50, 1, 5000),
                    int("len3", "MA #3 Length", 100, 1, 5000),
                    int("len4", "MA #4 Length", 200, 1, 5000),
                ],
                vec![
                    line("ma1", "MA #1", hex(0xf6c309)),
                    line("ma2", "MA #2", hex(0xfb9800)),
                    line("ma3", "MA #3", hex(0xfb6500)),
                    line("ma4", "MA #4", hex(0xf60c0c)),
                ],
            ),
            create: create_ma_ribbon,
        },
        Builtin {
            // The default fill color is the up color; each bar overrides it.
            spec: Spec {
                fills: vec![FillSpec::Plots {
                    upper: 0,
                    lower: 2,
                    color: transparent(MEDIAN_UP, 90),
                }],
                ..spec(
                    "median",
                    "Median",
                    "Median",
                    Category::Bands,
                    Placement::Overlay,
                    vec![
                        source("hl2"),
                        int("length", "Median Length", 3, 1, 5000),
                        int("atr_length", "ATR Length", 14, 1, 5000),
                        float("mult", "ATR Multiplier", 2.0, 0.0, 1000.0, 0.1),
                    ],
                    vec![
                        line("upper", "Upper", MEDIAN_UP),
                        PlotSpec {
                            width: 2,
                            ..line("median", "Median", MEDIAN_UP)
                        },
                        line("lower", "Lower", MEDIAN_UP),
                        line("median_ema", "Median EMA", palette::BLUE).hidden(),
                    ],
                )
            },
            create: create_median,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::super::test_support::flat_bars;
    use super::{MEDIAN_DOWN, MEDIAN_UP};
    use crate::families::testing::{
        assert_close, assert_incremental_matches_batch, bars_from_closes, run,
    };
    use crate::params::Value;

    /// Returns ribbon overrides selecting `kind` with lengths 1 to 4.
    fn ribbon(kind: &str) -> Vec<(&'static str, Value)> {
        vec![
            ("type", kind.into()),
            ("len1", 1.into()),
            ("len2", 2.into()),
            ("len3", 3.into()),
            ("len4", 4.into()),
        ]
    }

    /// Checks each ribbon average type by hand.
    #[test]
    fn ma_ribbon_computes_each_type() {
        // Closes 1, 2, 4, 8 with volumes 100 to 103 from the test bars.
        let bars = bars_from_closes(&[1.0, 2.0, 4.0, 8.0]);
        let nan = f64::NAN;
        let sma = run("ma_ribbon", &ribbon("SMA"), &bars);
        assert_close(&sma.plots[0], &[1.0, 2.0, 4.0, 8.0]);
        assert_close(&sma.plots[2], &[nan, nan, 7.0 / 3.0, 14.0 / 3.0]);
        assert_close(&sma.plots[3], &[nan, nan, nan, 15.0 / 4.0]);
        // EMA(2) seeds at 1.5, then 2/3*4 + 1/3*1.5 = 19/6.
        let ema = run("ma_ribbon", &ribbon("EMA"), &bars);
        assert_close(&ema.plots[1][..3], &[nan, 1.5, 19.0 / 6.0]);
        // RMA(2) seeds at 1.5, then (4 + 1.5) / 2.
        let rma = run("ma_ribbon", &ribbon("SMMA (RMA)"), &bars);
        assert_close(&rma.plots[1][..3], &[nan, 1.5, 2.75]);
        // WMA(3) of 1, 2, 4: (1 + 4 + 12) / 6.
        let wma = run("ma_ribbon", &ribbon("WMA"), &bars);
        assert_close(&wma.plots[2][..3], &[nan, nan, 17.0 / 6.0]);
        // VWMA(2) of 1 x 100 and 2 x 101.
        let vwma = run("ma_ribbon", &ribbon("VWMA"), &bars);
        assert_close(&vwma.plots[1][..2], &[nan, 302.0 / 201.0]);
        let mut silent = bars.clone();
        for bar in &mut silent {
            bar.volume = 0.0;
        }
        let silent = run("ma_ribbon", &ribbon("VWMA"), &silent);
        assert!(silent.plots[0].iter().all(|value| value.is_nan()));
        let flat = run("ma_ribbon", &ribbon("EMA"), &bars_from_closes(&[3.0; 5]));
        assert_close(&flat.plots[3][3..], &[3.0, 3.0]);
        for kind in ["SMA", "EMA", "SMMA (RMA)", "WMA", "VWMA"] {
            assert_incremental_matches_batch("ma_ribbon", &ribbon(kind), &bars);
        }
    }

    /// Checks the median, its ATR bands, EMA and colors by hand.
    #[test]
    fn median_bands_follow_the_atr() {
        // Prices 5, 1, 3, 4, 10 on bars without range: medians of three
        // are 3, 3, 4; ATR(1) is the close-to-close move 2, 1, 6; the
        // EMA(3) of the medians seeds at 10/3 on bar 4.
        let bars = flat_bars(&[(5.0, 1.0), (1.0, 1.0), (3.0, 1.0), (4.0, 1.0), (10.0, 1.0)]);
        let overrides = [
            ("length", 3.into()),
            ("atr_length", 1.into()),
            ("mult", 1.0.into()),
        ];
        let output = run("median", &overrides, &bars);
        let nan = f64::NAN;
        assert_close(&output.plots[1], &[nan, nan, 3.0, 3.0, 4.0]);
        assert_close(&output.plots[0], &[nan, nan, 5.0, 4.0, 10.0]);
        assert_close(&output.plots[2], &[nan, nan, 1.0, 2.0, -2.0]);
        assert_close(&output.plots[3], &[nan, nan, nan, nan, 10.0 / 3.0]);
        // The median is below a missing EMA until bar 4.
        assert_eq!(output.colors[1][3], Some(MEDIAN_DOWN));
        assert_eq!(output.colors[1][4], Some(MEDIAN_UP));
        // An even window takes the lower middle value.
        let even = run("median", &[("length", 2.into())], &bars);
        assert_close(&even.plots[1][1..3], &[1.0, 1.0]);
        let flat = run("median", &overrides, &flat_bars(&[(2.0, 1.0); 4]));
        assert_close(&flat.plots[0][2..], &[2.0, 2.0]);
        assert_close(&flat.plots[2][2..], &[2.0, 2.0]);
        assert_incremental_matches_batch("median", &overrides, &bars);
    }
}
