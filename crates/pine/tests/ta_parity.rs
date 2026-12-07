// SPDX-License-Identifier: MIT
//! Parity of the Pine `ta.*` built-ins with `joseph-indicators`.
//!
//! Each case runs a Pine script and the matching `joseph-indicators`
//! built-in study (from its `registry()`) or streaming primitive (from its
//! `ta` module) on the same seeded random-walk bars, which include a time
//! gap, a flat bar and a zero-volume bar, and requires the same `na` bars
//! and a relative error of at most 1e-9 everywhere else.

mod common;

use common::{HOUR, assert_series, h1, walk};
use joseph_indicators::{Context, Value as IValue, by_id, run_batch, ta};
use joseph_pine::{Bar, Timeframe, Unit};

/// Largest relative error allowed between the two engines.
const TOL: f64 = 1e-9;

/// Bars in each parity run: enough to cross several UTC days.
const N: usize = 600;

/// Returns the parity bars: an hourly seeded random walk.
fn bars() -> Vec<Bar> {
    walk(N, 42, HOUR)
}

/// Returns `bars` as `joseph-indicators` bars.
fn indicator_bars(bars: &[Bar]) -> Vec<joseph_indicators::Bar> {
    bars.iter()
        .map(|b| joseph_indicators::Bar::new(b.time, b.open, b.high, b.low, b.close, b.volume))
        .collect()
}

/// Runs the Pine `body` (under a v6 indicator header) on `bars` hourly and
/// returns its plots.
fn pine(body: &str, bars: &[Bar]) -> Vec<Vec<f64>> {
    let src = format!("//@version=6\nindicator(\"parity\")\n{body}");
    common::run(&src, bars, h1()).plots
}

/// Runs the registry built-in `id` with `overrides` on `bars` hourly in
/// UTC and returns its plots.
fn builtin(id: &str, overrides: &[(&str, IValue)], bars: &[Bar]) -> Vec<Vec<f64>> {
    let b = by_id(id).unwrap_or_else(|| panic!("no built-in {id}"));
    let context = Context {
        interval_ms: HOUR,
        ..Context::default()
    };
    run_batch(b, overrides, &context, &indicator_bars(bars))
        .unwrap_or_else(|e| panic!("{id}: {e}"))
        .plots
}

/// One comparison with a registry built-in.
struct Study {
    /// The Pine body, which plots the series to compare.
    pine: &'static str,
    /// The registry id.
    id: &'static str,
    /// Input overrides for the built-in.
    overrides: &'static [(&'static str, Num)],
    /// Pairs of (Pine plot, built-in plot) that must agree.
    pairs: &'static [(usize, usize)],
}

/// A numeric or text input override, `const`-friendly.
#[derive(Clone, Copy)]
enum Num {
    /// An integer.
    I(i64),
    /// A float.
    F(f64),
    /// Text.
    T(&'static str),
}

impl Num {
    /// Returns the override as a `joseph-indicators` value.
    fn value(self) -> IValue {
        match self {
            Num::I(v) => IValue::from(v),
            Num::F(v) => IValue::from(v),
            Num::T(v) => IValue::from(v),
        }
    }
}

/// Runs `study` on `bars` and returns a description of each mismatch.
fn compare(study: &Study, bars: &[Bar]) -> Vec<String> {
    let overrides: Vec<(&str, IValue)> = study
        .overrides
        .iter()
        .map(|(k, v)| (*k, v.value()))
        .collect();
    let ours = pine(study.pine, bars);
    let theirs = builtin(study.id, &overrides, bars);
    let mut out = Vec::new();
    for &(p, r) in study.pairs {
        let (a, b) = (&ours[p], &theirs[r]);
        if let Some(i) = (0..a.len()).find(|&i| !common::close_enough(a[i], b[i], TOL)) {
            out.push(format!(
                "{} ({}): Pine plot {p} vs built-in plot {r}: bar {i}: {} vs {}",
                study.id, study.pine, a[i], b[i]
            ));
        }
    }
    out
}

/// Runs every study of `studies` and fails with all mismatches.
fn check_all(studies: &[Study]) {
    let bars = bars();
    let failures: Vec<String> = studies.iter().flat_map(|s| compare(s, &bars)).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Moving averages that have a registry built-in.
const AVERAGES: &[Study] = &[
    Study {
        pine: "plot(ta.sma(close, 9))",
        id: "sma",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.ema(close, 9))",
        id: "ema",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.rma(close, 7))",
        id: "smma",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.wma(close, 9))",
        id: "wma",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.vwma(close, 20))",
        id: "vwma",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.hma(close, 9))",
        id: "hma",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.alma(close, 9, 0.85, 6))",
        id: "alma",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.sma(hl2, 14))",
        id: "sma",
        overrides: &[("length", Num::I(14)), ("source", Num::T("hl2"))],
        pairs: &[(0, 0)],
    },
];

/// Oscillators and volatility measures that have a registry built-in.
const OSCILLATORS: &[Study] = &[
    Study {
        pine: "plot(ta.stdev(close, 20))",
        id: "stdev",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.rsi(close, 14))",
        id: "rsi",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.atr(14))",
        id: "atr",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "k = ta.stoch(close, high, low, 14)\nplot(k)\nplot(ta.sma(k, 3))",
        id: "stoch",
        overrides: &[],
        pairs: &[(0, 0), (1, 1)],
    },
    Study {
        pine: "plot(ta.cci(hlc3, 20))",
        id: "cci",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.mfi(hlc3, 14))",
        id: "mfi",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.roc(close, 9))",
        id: "roc",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.mom(close, 10))",
        id: "mom",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.wpr(14))",
        id: "willr",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.cmo(close, 9))",
        id: "cmo",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "[m, s, h] = ta.macd(close, 12, 26, 9)\nplot(m)\nplot(s)\nplot(h)",
        id: "macd",
        overrides: &[],
        pairs: &[(0, 1), (1, 2), (2, 0)],
    },
    Study {
        pine: "[b, u, l] = ta.bb(close, 20, 2)\nplot(b)\nplot(u)\nplot(l)",
        id: "bb",
        overrides: &[],
        pairs: &[(0, 0), (1, 1), (2, 2)],
    },
    Study {
        pine: "[b, u, l] = ta.bb(close, 10, 2.5)\nplot(b)\nplot(u)\nplot(l)",
        id: "bb",
        overrides: &[("length", Num::I(10)), ("mult", Num::F(2.5))],
        pairs: &[(0, 0), (1, 1), (2, 2)],
    },
];

/// Trend and volume studies that have a registry built-in.
const TREND_AND_VOLUME: &[Study] = &[
    Study {
        pine: "[p, m, a] = ta.dmi(14, 14)\nplot(a)\nplot(p)\nplot(m)",
        id: "dmi",
        overrides: &[],
        pairs: &[(0, 0), (1, 1), (2, 2)],
    },
    Study {
        pine: "[p, m, a] = ta.dmi(14, 14)\nplot(a)",
        id: "adx",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.sar(0.02, 0.02, 0.2))",
        id: "psar",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.obv)",
        id: "obv",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.vwap(hlc3))",
        id: "vwap",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.pvt)",
        id: "pvt",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.accdist)",
        id: "ad",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(ta.rci(close, 10))",
        id: "rci",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        // The registry's Bollinger BandWidth is in percent; `ta.bbw` is
        // the ratio of the reference implementation.
        pine: "plot(100 * ta.bbw(close, 20, 2))",
        id: "bbw",
        overrides: &[],
        pairs: &[(0, 0)],
    },
    Study {
        pine: "plot(100 * ta.tsi(close, 13, 25))",
        id: "tsi",
        overrides: &[],
        pairs: &[(0, 0)],
    },
];

/// Checks the moving averages against the registry.
#[test]
fn moving_averages_match_the_registry() {
    check_all(AVERAGES);
}

/// Checks the oscillators and bands against the registry.
#[test]
fn oscillators_match_the_registry() {
    check_all(OSCILLATORS);
}

/// Checks DMI/ADX, SAR, OBV, VWAP, PVT, A/D, RCI, BBW and TSI against the
/// registry.
#[test]
fn trend_and_volume_match_the_registry() {
    check_all(TREND_AND_VOLUME);
}

/// Checks `ta.supertrend` against the registry's Supertrend, whose
/// up-trend plot holds the line while the direction is down (-1) and whose
/// down-trend plot holds it otherwise.
///
/// The two differ on the first bar only: the engine follows the reference
/// Pine implementation, whose `nz(upperBand[1])` makes the band 0 there,
/// and the registry gives `na`. The comparison starts on the second bar.
#[test]
fn supertrend_matches_the_registry() {
    let bars = bars();
    let ours = pine(
        "[st, dir] = ta.supertrend(3, 10)\nplot(dir < 0 ? st : na)\nplot(dir > 0 ? st : na)",
        &bars,
    );
    let theirs = builtin("supertrend", &[], &bars);
    assert_eq!(ours[1][0], 0.0);
    assert!(theirs[1][0].is_nan());
    assert_series("up trend", &ours[0][1..], &theirs[0][1..], TOL);
    assert_series("down trend", &ours[1][1..], &theirs[1][1..], TOL);
}

/// Feeds `f` with each bar of `bars` and returns its outputs.
fn stream(bars: &[Bar], mut f: impl FnMut(&Bar) -> f64) -> Vec<f64> {
    bars.iter().map(&mut f).collect()
}

/// Checks the built-ins that have a `joseph-indicators::ta` primitive but
/// no registry study of their own: rma, dev, highest/lowest, tr, linreg,
/// change and cum, and the window helpers sum and stdev with bias.
#[test]
fn primitives_match_the_ta_module() {
    let bars = bars();
    let ours = pine(
        "plot(ta.rma(close, 14))\n\
         plot(ta.dev(close, 20))\n\
         plot(ta.highest(high, 10))\n\
         plot(ta.lowest(low, 10))\n\
         plot(ta.tr)\n\
         plot(ta.tr(true))\n\
         plot(ta.linreg(close, 25, 0))\n\
         plot(ta.linreg(close, 25, 3))\n\
         plot(ta.change(close))\n\
         plot(ta.change(close, 3))\n\
         plot(ta.cum(volume))\n\
         plot(math.sum(close, 7))\n\
         plot(ta.ema(close, 21))\n\
         plot(ta.atr(5))\n\
         plot(ta.rsi(close, 3))\n\
         plot(ta.stoch(close, high, low, 5))\n\
         plot(ta.stdev(close, 10, false))\n\
         plot(ta.highest(10))\n\
         plot(ta.lowest(10))",
        &bars,
    );
    let mut rma = ta::Smooth::rma(14);
    let mut dev = ta::MeanDeviation::new(20);
    let mut highest = ta::Extreme::highest(10);
    let mut lowest = ta::Extreme::lowest(10);
    let mut highest2 = ta::Extreme::highest(10);
    let mut lowest2 = ta::Extreme::lowest(10);
    let mut tr = ta::TrueRange::default();
    let mut linreg = ta::Linreg::new(25, 0);
    let mut linreg3 = ta::Linreg::new(25, 3);
    let mut change = ta::Change::new(1);
    let mut change3 = ta::Change::new(3);
    let mut sum = ta::Sum::new(7);
    let mut ema = ta::Smooth::ema(21);
    let mut atr = ta::Atr::new(5);
    let mut rsi = ta::Rsi::new(3);
    let mut stoch = ta::Stoch::new(5);
    let mut biased = ta::Stdev::with_bias(10, false);
    let mut cum = 0.0;
    let mut prev_close = f64::NAN;
    let theirs: Vec<Vec<f64>> = vec![
        stream(&bars, |b| rma.update(b.close)),
        stream(&bars, |b| dev.update(b.close)),
        stream(&bars, |b| highest.update(b.high)),
        stream(&bars, |b| lowest.update(b.low)),
        // `ta.tr` is `na` without a previous close; the primitive is
        // `ta.tr(true)`, which falls back to high - low there.
        stream(&bars, |b| tr.update(b.high, b.low, b.close))
            .into_iter()
            .enumerate()
            .map(|(i, v)| if i == 0 { f64::NAN } else { v })
            .collect(),
        // `ta.tr(true)` is high - low when there is no previous close.
        stream(&bars, |b| {
            let v = if prev_close.is_nan() {
                b.high - b.low
            } else {
                (b.high - b.low)
                    .max((b.high - prev_close).abs())
                    .max((b.low - prev_close).abs())
            };
            prev_close = b.close;
            v
        }),
        stream(&bars, |b| linreg.update(b.close)),
        stream(&bars, |b| linreg3.update(b.close)),
        stream(&bars, |b| change.update(b.close)),
        stream(&bars, |b| change3.update(b.close)),
        stream(&bars, |b| {
            cum += b.volume;
            cum
        }),
        stream(&bars, |b| sum.update(b.close)),
        stream(&bars, |b| ema.update(b.close)),
        stream(&bars, |b| atr.update(b.high, b.low, b.close)),
        stream(&bars, |b| rsi.update(b.close)),
        stream(&bars, |b| stoch.update(b.close, b.high, b.low)),
        stream(&bars, |b| biased.update(b.close)),
        stream(&bars, |b| highest2.update(b.high)),
        stream(&bars, |b| lowest2.update(b.low)),
    ];
    let names = [
        "rma",
        "dev",
        "highest",
        "lowest",
        "tr",
        "tr(true)",
        "linreg",
        "linreg+3",
        "change",
        "change(3)",
        "cum",
        "math.sum",
        "ema",
        "atr",
        "rsi",
        "stoch",
        "stdev biased=false",
        "highest(len)",
        "lowest(len)",
    ];
    let failures: Vec<String> = names
        .iter()
        .enumerate()
        .filter_map(|(i, name)| {
            let (a, b) = (&ours[i], &theirs[i]);
            (0..a.len())
                .find(|&k| !common::close_enough(a[k], b[k], TOL))
                .map(|k| format!("{name}: bar {k}: Pine {} vs ta {}", a[k], b[k]))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Checks parity on daily bars too, where VWAP anchors every bar and the
/// averages see a different spacing.
#[test]
fn daily_bars_match_the_registry() {
    let bars = walk(300, 11, common::DAY);
    let ours = common::run(
        "//@version=6\nindicator(\"daily\")\nplot(ta.ema(close, 20))\nplot(ta.rsi(close, 14))\nplot(ta.atr(14))\nplot(ta.vwap(hlc3))",
        &bars,
        Timeframe::new(1, Unit::Day),
    )
    .plots;
    let context = Context {
        interval_ms: common::DAY,
        ..Context::default()
    };
    let ibars = indicator_bars(&bars);
    let run = |id: &str| {
        run_batch(by_id(id).expect("registry id"), &[], &context, &ibars)
            .expect("built-in runs")
            .plots
    };
    let ema = run_batch(
        by_id("ema").expect("ema"),
        &[("length", IValue::from(20))],
        &context,
        &ibars,
    )
    .expect("ema runs")
    .plots;
    // The registry hides its VWAP on daily charts unless asked not to.
    let vwap = run_batch(
        by_id("vwap").expect("vwap"),
        &[("hide_daily", IValue::from(false))],
        &context,
        &ibars,
    )
    .expect("vwap runs")
    .plots;
    assert_series("ema", &ours[0], &ema[0], TOL);
    assert_series("rsi", &ours[1], &run("rsi")[0], TOL);
    assert_series("atr", &ours[2], &run("atr")[0], TOL);
    assert_series("vwap", &ours[3], &vwap[0], TOL);
}
