// SPDX-License-Identifier: AGPL-3.0-only
//! Golden outputs of every built-in that the Python bindings must reproduce.
//!
//! This test evaluates [`joseph_indicators::run_batch`] for each of the 102
//! single-symbol built-ins, plus a few non-default inputs, on deterministic bars and
//! compares the result with `tests/fixtures/parity.json`. The market engine's
//! pytest suite (`tests/unit/scripts/test_rust_builtins.py`) runs the same
//! cases through the `joseph_indicators` extension and requires identical
//! values. Regenerate the fixture after an intended change with
//! `JOSEPH_UPDATE_FIXTURES=1 cargo test -p joseph-indicators-py --test parity`.

use joseph_indicators::{Bar, Context, InputKind, Value, registry, run_batch};
use joseph_indicators_py::{convert, describe};
use serde_json::{Value as Json, json};
use std::path::PathBuf;

/// Number of hourly bars the fixture evaluates.
const BAR_COUNT: usize = 300;

/// Start of the first bar: 2024-01-01T00:00:00Z in epoch milliseconds.
const START_MS: i64 = 1_704_067_200_000;

/// Width of one bar in milliseconds.
const INTERVAL_MS: i64 = 3_600_000;

/// Returns the next value of the 64-bit linear congruential `state`.
fn next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state >> 33
}

/// Returns deterministic hourly bars as a random walk in whole cents.
fn bars() -> Vec<Bar> {
    let mut state = 0x6a6f_7365_7068_u64;
    let mut close_cents: i64 = 1_000_000;
    (0..BAR_COUNT)
        .map(|index| {
            let open = close_cents + (next(&mut state) % 41) as i64 - 20;
            let close = open + (next(&mut state) % 301) as i64 - 150;
            let high = open.max(close) + (next(&mut state) % 120) as i64;
            let low = open.min(close) - (next(&mut state) % 120) as i64;
            let volume = 500 + (next(&mut state) % 9_500) as i64;
            close_cents = close;
            let time_ms = START_MS + INTERVAL_MS * index as i64;
            Bar::new(
                time_ms,
                open as f64 / 100.0,
                high as f64 / 100.0,
                low as f64 / 100.0,
                close as f64 / 100.0,
                volume as f64,
            )
        })
        .collect()
}

/// Returns the non-default inputs evaluated besides every default.
fn overridden() -> Vec<(&'static str, Vec<(&'static str, Value)>)> {
    vec![
        ("ema", vec![("length", 9.into()), ("source", "hl2".into())]),
        ("sma", vec![("length", 10.into())]),
        ("bb", vec![("length", 10.into()), ("mult", 2.5.into())]),
        ("rsi", vec![("length", 7.into())]),
        ("atr", vec![("length", 10.into())]),
        (
            "macd",
            vec![
                ("fast", 8.into()),
                ("slow", 21.into()),
                ("signal", 5.into()),
            ],
        ),
    ]
}

/// Returns the series `values` with missing values as `null`.
fn series(values: &[f64]) -> Json {
    Json::Array(
        values
            .iter()
            .map(|value| describe::number(*value))
            .collect(),
    )
}

/// Returns the expected output of `id` with `overrides` on `bars`.
fn case(id: &str, overrides: &[(&str, Value)], bars: &[Bar]) -> Json {
    let builtin = convert::builtin(id).expect("the fixture names registered built-ins");
    let context = Context {
        interval_ms: INTERVAL_MS,
        ..Context::default()
    };
    let output = run_batch(builtin, overrides, &context, bars).expect("fixture inputs are valid");
    let plots = builtin
        .spec
        .plots
        .iter()
        .zip(&output.plots)
        .map(|(plot, values)| (plot.id.to_owned(), series(values)));
    let colors = builtin
        .spec
        .plots
        .iter()
        .zip(&output.colors)
        .filter(|(_, colors)| colors.iter().any(Option::is_some))
        .map(|(plot, colors)| (plot.id.to_owned(), describe::colors(colors)));
    let fill_colors = output
        .fill_colors
        .iter()
        .enumerate()
        .filter(|(_, colors)| colors.iter().any(Option::is_some))
        .map(|(index, colors)| (index.to_string(), describe::colors(colors)));
    json!({
        "id": id,
        "params": describe::object(
            overrides
                .iter()
                .map(|(input, value)| ((*input).to_owned(), describe::value(value)))
        ),
        "plots": describe::object(plots),
        "colors": describe::object(colors),
        "fill_colors": describe::object(fill_colors),
        "drawings": output.drawings.iter().map(describe::drawing).collect::<Vec<_>>(),
    })
}

/// Returns the whole fixture: bars, context and every case.
fn fixture() -> Json {
    let bars = bars();
    // Built-ins that read a second symbol need an aligned series the
    // single-symbol script context cannot supply, so they have no case.
    let mut cases: Vec<Json> = registry()
        .iter()
        .filter(|builtin| {
            !builtin
                .spec
                .inputs
                .iter()
                .any(|input| matches!(input.kind, InputKind::Symbol))
        })
        .map(|builtin| case(builtin.spec.id, &[], &bars))
        .collect();
    cases.extend(
        overridden()
            .iter()
            .map(|(id, overrides)| case(id, overrides, &bars)),
    );
    json!({
        "interval_ms": INTERVAL_MS,
        "time_zone": "UTC",
        "bars": bars
            .iter()
            .map(|bar| json!([
                bar.time_ms,
                describe::number(bar.open),
                describe::number(bar.high),
                describe::number(bar.low),
                describe::number(bar.close),
                describe::number(bar.volume),
            ]))
            .collect::<Vec<_>>(),
        "cases": cases,
    })
}

/// Returns `fixture` as compact JSON with one case per line, so a change to
/// one built-in shows as a one-line diff.
fn render(fixture: &Json) -> String {
    let compact = |value: &Json| serde_json::to_string(value).expect("the fixture serializes");
    let mut head = fixture.clone();
    let cases = head
        .as_object_mut()
        .and_then(|object| object.remove("cases"))
        .expect("the fixture has cases");
    let head = compact(&head);
    let lines: Vec<String> = cases
        .as_array()
        .expect("cases is an array")
        .iter()
        .map(compact)
        .collect();
    format!(
        "{},\n\"cases\":[\n{}\n]}}\n",
        head.strip_suffix('}').expect("an object ends with a brace"),
        lines.join(",\n")
    )
}

/// Checks the checked-in fixture against fresh Rust output.
#[test]
fn fixture_matches_run_batch() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parity.json");
    let expected = render(&fixture());
    if std::env::var_os("JOSEPH_UPDATE_FIXTURES").is_some() {
        std::fs::create_dir_all(path.parent().expect("the fixture path has a parent"))
            .expect("the fixture directory is writable");
        std::fs::write(&path, &expected).expect("the fixture is writable");
    }
    let stored = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        stored == expected,
        "{} is stale; regenerate it with JOSEPH_UPDATE_FIXTURES=1 cargo test -p \
         joseph-indicators-py --test parity",
        path.display()
    );
}

/// Checks that the fixture covers all 102 built-ins with plausible bars.
#[test]
fn fixture_covers_every_builtin() {
    let fixture = fixture();
    let cases = fixture["cases"].as_array().expect("cases is an array");
    assert_eq!(cases.len(), 102 + overridden().len());
    let bars = bars();
    assert!(bars.iter().all(|bar| bar.low <= bar.open.min(bar.close)));
    assert!(bars.iter().all(|bar| bar.high >= bar.open.max(bar.close)));
    assert!(bars.iter().all(|bar| bar.low > 0.0));
}
