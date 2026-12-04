// SPDX-License-Identifier: AGPL-3.0-only
//! Test helpers shared by the family modules.

use crate::bar::Bar;
use crate::params::Value;
use crate::study::{Context, Output, Study, run_batch};

/// One minute in milliseconds, the bar width of generated test bars.
pub(crate) const MINUTE_MS: i64 = 60_000;

/// Returns one-minute bars from 2024-01-01 UTC whose close is each of
/// `closes`, opening at the previous close, with high one above and low one
/// below the body, and volume 100 plus the bar index.
pub(crate) fn bars_from_closes(closes: &[f64]) -> Vec<Bar> {
    const START_MS: i64 = 1_704_067_200_000;
    let mut previous = closes.first().copied().unwrap_or_default();
    closes
        .iter()
        .enumerate()
        .map(|(index, &close)| {
            let open = previous;
            previous = close;
            Bar::new(
                START_MS + index as i64 * MINUTE_MS,
                open,
                open.max(close) + 1.0,
                open.min(close) - 1.0,
                close,
                100.0 + index as f64,
            )
        })
        .collect()
}

/// Runs built-in `id` over `bars` with `overrides` in a UTC context.
///
/// # Panics
///
/// Panics if `id` is unregistered or an override is invalid.
pub(crate) fn run(id: &str, overrides: &[(&str, Value)], bars: &[Bar]) -> Output {
    let builtin = crate::by_id(id).unwrap_or_else(|| panic!("`{id}` is not registered"));
    let context = Context {
        interval_ms: MINUTE_MS,
        ..Context::default()
    };
    run_batch(builtin, overrides, &context, bars).expect("valid test overrides")
}

/// Asserts that `actual` equals `expected` within 1e-9, with missing equal to missing.
pub(crate) fn assert_close(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len(), "series lengths differ");
    for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (a.is_nan() && e.is_nan()) || (a - e).abs() <= 1e-9 * e.abs().max(1.0),
            "index {index}: got {a}, expected {e}"
        );
    }
}

/// Asserts that streaming `id` bar by bar, with a provisional checkpoint
/// before each bar, matches the batch output for every plot.
pub(crate) fn assert_incremental_matches_batch(
    id: &str,
    overrides: &[(&str, Value)],
    bars: &[Bar],
) {
    let batch = run(id, overrides, bars);
    let builtin = crate::by_id(id).expect("registered built-in");
    let mut study: Box<dyn Study> = builtin
        .instantiate(overrides, &Context::default())
        .expect("valid test overrides");
    for (index, bar) in bars.iter().enumerate() {
        // A provisional evaluation of the bar must not change the closed state.
        let mut provisional = study.checkpoint();
        let mut wobble = *bar;
        wobble.close += 0.5;
        provisional.update(&wobble);
        let step = study.update(bar);
        for (plot, value) in step.values.iter().enumerate() {
            assert_close(&[*value], &[batch.plots[plot][index]]);
        }
    }
}
