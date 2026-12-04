// SPDX-License-Identifier: AGPL-3.0-only
//! Registry-wide acceptance checks for the 102 built-in indicators and the
//! extra built-ins registered beside them.
//!
//! The expected IDs are the OpenTern v0.3.15 native registry listed in the
//! migration proposal, section "102 個 Rust 內建指標", which also requires
//! the script-provided Correlation Coefficient as a separate Rust built-in.

use joseph_indicators::{
    Bar, Context, FillSpec, InputKind, Params, align, by_id, registry, run_batch, run_batch_aligned,
};
use std::collections::BTreeSet;

/// Every registry ID the migration must deliver, grouped by source module.
const EXPECTED: [&str; 102] = [
    // ma.rs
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
    // bands.rs
    "bb",
    "bbpb",
    "bbw",
    "dc",
    "env",
    "kc",
    // trend.rs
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
    "vwap",
    // osc.rs
    "ao",
    "atr",
    "bbp",
    "bop",
    "cci",
    "cmo",
    "coppock",
    "efi",
    "fisher",
    "hv",
    "kst",
    "macd",
    "mom",
    "ppo",
    "roc",
    "rsi",
    "stdev",
    "stoch",
    "stochrsi",
    "tsi",
    "uo",
    "willr",
    // volume.rs
    "ad",
    "cmf",
    "eom",
    "mfi",
    "obv",
    "pvt",
    "volume",
    "vosc",
    // wave2.rs
    "adr",
    "chaikin_osc",
    "chop_zone",
    "ckstop",
    "crsi",
    "fractals",
    "kvo",
    "ma_ribbon",
    "majority_rule",
    "median",
    "moon",
    "net_volume",
    "pivots_hl",
    "rci",
    "rci_ribbon",
    "rvgi",
    "rvi",
    "sessions",
    "smi",
    "smi_ergodic",
    "smi_ergodic_osc",
    "stderr",
    "stderr_bands",
    "trend_strength",
    "twap",
    "volatility_stop",
    "volume_24h",
    "woodies_cci",
    // drawn.rs
    "auto_fib",
    "auto_fib_ext",
    "linreg_channel",
    "pivots_std",
    "zigzag",
    // charted.rs
    "seasonality",
    "vap",
    "vpsv",
    "vpvr",
];

/// Built-ins registered beyond the 102 baseline IDs.
const EXTRA: [&str; 1] = ["correlation"];

/// One hour in milliseconds, the width of the generated bars.
const HOUR_MS: i64 = 3_600_000;

/// Returns 600 hourly bars from 2023-01-02 UTC with a trend, a cycle and
/// deterministic noise, so every study leaves its warmup.
fn sample_bars() -> Vec<Bar> {
    const START_MS: i64 = 1_672_617_600_000;
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut noise = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 1_000) as f64 / 1_000.0 - 0.5
    };
    let mut close = 100.0;
    (0..600)
        .map(|index| {
            let open = close;
            close = 100.0 + index as f64 * 0.05 + 8.0 * (index as f64 / 24.0).sin() + noise();
            let high = open.max(close) + 0.5 + noise().abs();
            let low = open.min(close) - 0.5 - noise().abs();
            let volume = 1_000.0 + 400.0 * noise();
            Bar::new(START_MS + index * HOUR_MS, open, high, low, close, volume)
        })
        .collect()
}

/// Returns the chart context of the generated bars.
fn context() -> Context {
    Context {
        interval_ms: HOUR_MS,
        ..Context::default()
    }
}

/// Returns the registered IDs, checking that none repeats.
fn registered_ids() -> BTreeSet<&'static str> {
    let ids: Vec<&str> = registry().iter().map(|builtin| builtin.spec.id).collect();
    let actual: BTreeSet<&str> = ids.iter().copied().collect();
    assert_eq!(actual.len(), ids.len(), "duplicate registered ID");
    actual
}

/// Checks that every one of the 102 baseline IDs is registered, once each.
#[test]
fn registry_holds_the_102_baseline_ids() {
    let expected: BTreeSet<&str> = EXPECTED.into_iter().collect();
    assert_eq!(expected.len(), 102, "duplicate expected ID");
    let actual = registered_ids();
    let missing: Vec<_> = expected.difference(&actual).collect();
    assert!(missing.is_empty(), "missing {missing:?}");
}

/// Checks that the registry holds exactly the baseline plus the extra IDs.
#[test]
fn registry_holds_exactly_the_expected_ids() {
    let expected: BTreeSet<&str> = EXPECTED.into_iter().chain(EXTRA).collect();
    assert_eq!(
        expected.len(),
        EXPECTED.len() + EXTRA.len(),
        "duplicate expected ID"
    );
    let actual = registered_ids();
    let missing: Vec<_> = expected.difference(&actual).collect();
    let extra: Vec<_> = actual.difference(&expected).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "missing {missing:?}, extra {extra:?}"
    );
}

/// Checks that only the extra correlation reads a second symbol, so every
/// baseline study keeps its chart-only contract.
#[test]
fn only_correlation_declares_a_secondary_series() {
    for builtin in registry() {
        let symbols = builtin.spec.symbol_inputs().count();
        let expected = usize::from(builtin.spec.id == "correlation");
        assert_eq!(symbols, expected, "{}: symbol inputs", builtin.spec.id);
    }
}

/// Checks the cross-symbol path end to end through the public API: a second
/// series with a gap and an extra bar is aligned to the chart, evaluated in
/// batch and streamed with provisional updates, with the same result.
#[test]
fn correlation_streams_an_aligned_second_symbol_like_its_batch() {
    let chart = sample_bars();
    let mut other: Vec<Bar> = chart
        .iter()
        .map(|bar| Bar {
            close: 200.0 - bar.close + (bar.time_ms / HOUR_MS % 7) as f64,
            ..*bar
        })
        .collect();
    // The second symbol has no bar at index 100 and an off-grid bar instead.
    other[100].time_ms += HOUR_MS / 2;
    let aligned = align(&chart, &other);
    assert!(aligned[100].is_none() && aligned[99].is_some());
    let builtin = by_id("correlation").expect("correlation is registered");
    let batch = run_batch_aligned(builtin, &[], &context(), &chart, &[&aligned])
        .expect("defaults resolve")
        .plots
        .remove(0);
    let length = 20;
    assert!(batch[..length - 1].iter().all(|value| value.is_nan()));
    assert!(batch[100..100 + length].iter().all(|value| value.is_nan()));
    assert!(
        batch[length - 1..100]
            .iter()
            .chain(&batch[100 + length..])
            .all(|value| (-1.0..=1.0).contains(value))
    );
    let mut study = builtin
        .instantiate(&[], &context())
        .expect("defaults resolve");
    for (index, bar) in chart.iter().enumerate() {
        let mut provisional = study.checkpoint();
        let mut forming = *bar;
        forming.close = (forming.close + forming.high) / 2.0;
        provisional.update_with(&forming, &[aligned[index]]);
        let value = study.update_with(bar, &[aligned[index]]).values[0];
        let expected = batch[index];
        assert!(
            (value.is_nan() && expected.is_nan()) || value == expected,
            "bar {index}: {value} vs {expected}"
        );
    }
}

/// Checks each declaration: unique plot and input IDs, valid fills, offsets
/// that read integer inputs, and defaults that pass validation.
#[test]
fn every_spec_is_self_consistent() {
    for builtin in registry() {
        let spec = &builtin.spec;
        let id = spec.id;
        let plots: BTreeSet<&str> = spec.plots.iter().map(|plot| plot.id).collect();
        assert_eq!(plots.len(), spec.plots.len(), "{id}: duplicate plot ID");
        let inputs: BTreeSet<&str> = spec.inputs.iter().map(|input| input.id).collect();
        assert_eq!(inputs.len(), spec.inputs.len(), "{id}: duplicate input ID");
        for fill in &spec.fills {
            let (upper, lower, count) = match fill {
                FillSpec::Plots { upper, lower, .. } => (*upper, *lower, spec.plots.len()),
                FillSpec::Levels { upper, lower, .. } => (*upper, *lower, spec.levels.len()),
            };
            assert!(upper < count && lower < count, "{id}: fill out of range");
        }
        for plot in &spec.plots {
            if let Some(input) = plot.offset.input() {
                let kind = spec.input(input).map(|declared| &declared.kind);
                assert!(
                    matches!(kind, Some(InputKind::Int { .. })),
                    "{id}: offset of `{}` reads non-integer input `{input}`",
                    plot.id
                );
            }
        }
        let params = Params::resolve(spec, &[]).expect("defaults resolve");
        for plot in &spec.plots {
            plot.offset.resolve(&params);
        }
    }
}

/// Checks that every built-in runs over the sample with its defaults, emits
/// one value per plot per bar, and reproduces its batch output when streamed
/// with a provisional update before each closed bar.
#[test]
fn every_builtin_streams_like_its_batch() {
    let bars = sample_bars();
    for builtin in registry() {
        let id = builtin.spec.id;
        let batch = run_batch(builtin, &[], &context(), &bars).expect("defaults resolve");
        assert_eq!(
            batch.plots.len(),
            builtin.spec.plots.len(),
            "{id}: plot count"
        );
        assert!(
            batch.plots.iter().all(|series| series.len() == bars.len()),
            "{id}: series length"
        );
        let mut study = builtin
            .instantiate(&[], &context())
            .expect("defaults resolve");
        for (index, bar) in bars.iter().enumerate() {
            let mut provisional = study.checkpoint();
            let mut forming = *bar;
            forming.close = (forming.close + forming.high) / 2.0;
            provisional.update(&forming);
            let step = study.update(bar);
            for (plot, value) in step.values.iter().enumerate() {
                let expected = batch.plots[plot][index];
                assert!(
                    (value.is_nan() && expected.is_nan()) || value == &expected,
                    "{id}: plot {plot} differs at bar {index}: {value} vs {expected}"
                );
            }
        }
        assert_eq!(study.drawings(), batch.drawings, "{id}: drawings differ");
    }
}
