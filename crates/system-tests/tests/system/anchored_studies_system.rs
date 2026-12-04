// SPDX-License-Identifier: AGPL-3.0-only
//! Port of `system-tests/tests/test_anchored_studies_system.py`: anchored
//! built-in studies of the market engine.
//!
//! A run reads at most 5,000 bars from `from_ms` (the newest are kept), so
//! an anchor further back is reported by the script as outside the loaded
//! bars instead of being drawn from the wrong bar. Runs end at a fixed
//! `to_ms` on the 24x7 DEMO perpetual, which makes bar counts exact.

use joseph_system_tests::clock::{MINUTE_MS, ny_ms};
use joseph_system_tests::{Api, MOCK_BTC, session};
use serde_json::{Value, json};

/// Most bars one script run reads.
const RUN_LIMIT: i64 = 5_000;

/// A fixed end time on a 1m bar boundary (Wed 18 Nov 2026 12:00 ET).
fn at_ms() -> i64 {
    ny_ms(2026, 11, 18, 12, 0)
}

/// Runs `script_id` with `inputs` anchored `bars_back` 1m bars before
/// [`at_ms`] and returns its batch entry.
fn run(market: &Api, script_id: &str, bars_back: i64, inputs: Value) -> Value {
    let anchor = at_ms() - bars_back * MINUTE_MS;
    let mut inputs = inputs;
    inputs["anchor_ms"] = json!(anchor);
    let body = market
        .post(
            "/v1/scripts/run-batch",
            &json!({
                "instrument_id": MOCK_BTC,
                "tf": "1m",
                "from_ms": anchor,
                "to_ms": at_ms(),
                "limit": RUN_LIMIT,
                "runs": [{"script_id": script_id, "inputs": inputs}],
            }),
        )
        .expect_json(&[200]);
    let results = body["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "{body}");
    results[0].clone()
}

/// Returns the first cell of every table `result` draws.
fn tables(result: &Value) -> Vec<String> {
    result["visuals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|visual| visual["kind"] == "table")
        .map(|visual| match &visual["data"]["rows"][0][0] {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .collect()
}

/// Checks that the VWAP counts bars from the anchor bar through the end.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_anchored_vwap_starts_at_its_anchor_bar() {
    let Some(s) = session() else { return };
    let entry = run(
        &s.market(),
        "builtin:anchored_vwap",
        300,
        json!({"anchor": "time"}),
    );
    s.validate("python-scripts.schema.json", "ScriptBatchEntry", &entry);
    let result = &entry["result"];
    let bars = result["plots"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|plot| plot["name"] == "Bars")
        .unwrap_or_else(|| panic!("no Bars plot in {result}"));
    let counted: Vec<f64> = bars["points"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|point| point["value"].as_f64().expect("numeric value"))
        .collect();
    assert_eq!(counted.first().copied(), Some(1.0));
    assert_eq!(counted.last().copied(), Some(300.0));
    assert!(tables(result).is_empty(), "{result}");
}

/// Checks that an anchor before the loaded bars draws nothing and says so.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_anchor_beyond_the_run_limit_is_reported() {
    let Some(s) = session() else { return };
    let market = s.market();
    for (script_id, inputs) in [
        ("builtin:anchored_vwap", json!({"anchor": "time"})),
        ("builtin:regression_channel", json!({})),
    ] {
        let entry = run(&market, script_id, RUN_LIMIT + 10, inputs);
        let result = &entry["result"];
        assert_eq!(
            tables(result),
            ["Anchor is outside the loaded bars"],
            "{script_id}"
        );
        assert!(
            !result["visuals"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|visual| visual["kind"] == "line"),
            "{script_id}: {result}"
        );
    }
}
