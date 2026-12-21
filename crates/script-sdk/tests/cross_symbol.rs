// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The cross-symbol `correlation` built-in fed through the script binding.
//!
//! The guest Indicator declares a same-resolution peer symbol request,
//! pairs each chart bar with that symbol's bar through
//! [`Context::secondary_bar`] and feeds both series to the built-in study —
//! the same bar loop a Wasm guest runs ([`Entrypoint::evaluate`]). The
//! expected values mirror the `correlation` built-in's hand-computed
//! Pearson vectors and gap rules, and the parity case proves the binding
//! feeds both series exactly as `joseph_indicators::run_batch_aligned`
//! does.

use joseph_script_sdk::indicators::{
    self, Bar as IndicatorBar, Context as IndicatorContext, Study, Value, align, run_batch_aligned,
};
use joseph_script_sdk::runtime::{Entrypoint, IndicatorEntry};
use joseph_script_sdk::wire::{Bar, GuestInput, Simulation};
use joseph_script_sdk::{
    ABI_VERSION, Context, Declaration, Indicator, Input, Inputs, Request, Role, Script, ScriptError,
};
use serde_json::{Map, json};
use std::collections::BTreeMap;

/// One hour in UTC epoch milliseconds, the resolution of the test chart.
const HOUR_MS: i64 = 3_600_000;

/// Plots the Pearson correlation of the chart's and the peer symbol's
/// close over the last `length` aligned bars.
#[derive(Default)]
struct Correlation {
    /// Streaming built-in study, created from the length input.
    study: Option<Box<dyn Study>>,
}

impl Script for Correlation {
    /// Declares the length and the peer symbol's same-resolution request.
    fn declaration() -> Declaration {
        Declaration::new("rust_correlation")
            .title("Correlation (Rust)")
            .description("Pearson correlation of the chart's and a peer symbol's close.")
            .category("Oscillators")
            .overlay(false)
            .input(
                "length",
                Input::new(3).title("Length").minimum(1.0).maximum(500.0),
            )
            .request("peer", Request::new("1h").symbol("test:spot:BBB"))
    }

    /// Creates the built-in study from the length input.
    fn start(&mut self, inputs: &Inputs) -> Result<(), ScriptError> {
        let builtin = indicators::by_id("correlation")
            .ok_or_else(|| ScriptError::failed("the correlation built-in is missing"))?;
        let overrides = [("length", Value::Int(inputs.i64("length")?))];
        self.study = Some(
            builtin
                .instantiate(&overrides, &IndicatorContext::default())
                .map_err(|error| ScriptError::failed(error.to_string()))?,
        );
        Ok(())
    }
}

impl Indicator for Correlation {
    /// Feeds the chart bar and the peer bar of the same start to the
    /// study and plots the correlation, leaving a gap where the study's
    /// value is missing.
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let study = self
            .study
            .as_mut()
            .ok_or_else(|| ScriptError::failed("the study was not started"))?;
        let secondary = [ctx.secondary_bar("peer")?.map(|bar| bar.to_indicator_bar())];
        let step = study.update_with(&ctx.bar().to_indicator_bar(), &secondary);
        ctx.plot("CC", step.values.first().copied().unwrap_or(f64::NAN))
    }
}

/// Returns `closes` as hourly bars opening at the previous close, with the
/// body straddled by one on each side, like the indicators' test bars.
fn bars(closes: &[f64]) -> Vec<Bar> {
    let mut previous = closes.first().copied().unwrap_or_default();
    closes
        .iter()
        .enumerate()
        .map(|(index, &close)| {
            let mut bar = Bar::new(
                index as i64 * HOUR_MS,
                previous,
                previous.max(close) + 1.0,
                previous.min(close) - 1.0,
                close,
                100.0 + index as f64,
            );
            bar.end_ms = Some((index as i64 + 1) * HOUR_MS);
            previous = close;
            bar
        })
        .collect()
}

/// Runs the guest over the chart `closes` and the peer `peers` with
/// `length`, and returns the CC plot's values, one per chart bar, with
/// gaps as None.
fn run(closes: &[f64], peers: &[Bar], length: i64) -> Vec<Option<f64>> {
    let mut extra_series = BTreeMap::new();
    extra_series.insert("peer".into(), peers.to_vec());
    let mut params = Map::new();
    params.insert("length".into(), json!(length));
    let input = GuestInput {
        abi: ABI_VERSION,
        role: Role::Indicator,
        params,
        bars: bars(closes),
        intrabars: Vec::new(),
        extra_series,
        periods: BTreeMap::new(),
        instrument_id: "test:spot:AAA".into(),
        timeframe: "1h".into(),
        snapshot: Map::new(),
        simulation: Simulation::default(),
        strategy_settings: None,
    };
    let result = IndicatorEntry::<Correlation>::evaluate(input).expect("the guest runs");
    let plot = result.plots.first().expect("the guest plots one series");
    assert_eq!(plot.name, "CC");
    assert_eq!(plot.points.len(), closes.len(), "one point per chart bar");
    plot.points.iter().map(|point| point.value).collect()
}

/// Returns the study's batch output over the chart `closes` and the peer
/// `peers`, aligned by bar start, with missing values as None — the
/// reference the binding must reproduce.
fn batch(closes: &[f64], peers: &[Bar], length: i64) -> Vec<Option<f64>> {
    let chart: Vec<IndicatorBar> = bars(closes).iter().map(Bar::to_indicator_bar).collect();
    let peer: Vec<IndicatorBar> = peers.iter().map(Bar::to_indicator_bar).collect();
    let builtin = indicators::by_id("correlation").expect("the built-in is registered");
    let overrides = [("length", Value::Int(length))];
    let aligned = align(&chart, &peer);
    let output = run_batch_aligned(
        builtin,
        &overrides,
        &IndicatorContext::default(),
        &chart,
        &[&aligned],
    )
    .expect("valid overrides");
    output
        .plots
        .first()
        .expect("one plot")
        .iter()
        .map(|value| (!value.is_nan()).then_some(*value))
        .collect()
}

/// Returns the correlation of 1, 2, 3 with 2, 4, 7, worked out in
/// [`matches_the_hand_computed_pearson_values`].
fn first_window() -> f64 {
    5.0 / (76.0f64 / 3.0).sqrt()
}

/// Asserts that `actual` equals `expected` within 1e-9, with missing equal
/// to missing, like the indicators' family tests.
fn assert_close(actual: &[Option<f64>], expected: &[Option<f64>]) {
    assert_eq!(actual.len(), expected.len(), "series lengths differ");
    for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
        match (a, e) {
            (None, None) => {}
            (Some(a), Some(e)) => assert!(
                (a - e).abs() <= 1e-9 * e.abs().max(1.0),
                "index {index}: got {a}, expected {e}"
            ),
            _ => panic!("index {index}: got {a:?}, expected {e:?}"),
        }
    }
}

/// Checks the binding against the built-in's hand-computed Pearson
/// vectors: window 1, 2, 3 against 2, 4, 7 gives 5 / sqrt(76/3); window
/// 2, 3, 5 against 4, 7, 1 gives -6 / sqrt(84); window 3, 5, 4 against
/// 7, 1, 4 gives -1.
#[test]
fn matches_the_hand_computed_pearson_values() {
    let closes = [1.0, 2.0, 3.0, 5.0, 4.0];
    let peers = bars(&[2.0, 4.0, 7.0, 1.0, 4.0]);
    assert_close(
        &run(&closes, &peers, 3),
        &[
            None,
            None,
            Some(first_window()),
            Some(-6.0 / 84f64.sqrt()),
            Some(-1.0),
        ],
    );
}

/// Checks that a peer bar starting between chart bars and a peer gap both
/// stay missing, and that the series recovers once the gap leaves the
/// window.
#[test]
fn gaps_and_misalignment_stay_missing() {
    // The peer skips the chart's fourth bar and prints one half an hour
    // late, which no chart bar starts at.
    let closes = [1.0, 2.0, 3.0, 5.0, 4.0, 6.0];
    let mut peers = bars(&[2.0, 4.0, 7.0, 1.0, 4.0, 3.0]);
    peers[3].time_ms += HOUR_MS / 2;
    peers[3].end_ms = peers[3].end_ms.map(|end| end + HOUR_MS / 2);
    assert_close(
        &run(&closes, &peers, 3),
        &[None, None, Some(first_window()), None, None, None],
    );
    // A peer bar missing entirely keeps every window holding it missing;
    // the window of bars 2, 3, 4 recovers at -1 once the gap leaves.
    let closes = [1.0, 2.0, 3.0, 5.0, 4.0, 6.0, 7.0];
    let mut peers = bars(&[2.0, 4.0, 7.0, 1.0, 4.0, 3.0, 2.0]);
    peers.remove(1);
    let values = run(&closes, &peers, 3);
    assert!(values[..4].iter().all(Option::is_none));
    assert_close(&values[4..5], &[Some(-1.0)]);
}

/// Checks that the binding reproduces `run_batch_aligned` exactly over a
/// longer gapped series: the same values and the same missing windows.
#[test]
fn the_binding_matches_run_batch_aligned() {
    let closes: Vec<f64> = (0..12)
        .map(|index| 100.0 + (index as f64 * 0.7).sin() * 5.0)
        .collect();
    let mut peers = bars(
        &(0..12)
            .map(|index| 50.0 + (index as f64 * 0.5).cos() * 3.0 + index as f64 * 0.1)
            .collect::<Vec<f64>>(),
    );
    peers.remove(9);
    peers.remove(4);
    let values = run(&closes, &peers, 4);
    assert_close(&values, &batch(&closes, &peers, 4));
    // The windows holding a missing peer bar stay missing, the rest compute.
    assert!(values.iter().any(Option::is_none));
    assert!(values.iter().any(Option::is_some));
}
