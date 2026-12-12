// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Python and Rust SDK strategies on the running Market service (Python or
//! Rust) run on the broker emulator Pine strategies use, and return the same
//! Strategy Report contract.
//!
//! One generic strategy exists three times: the Python plugin
//! [`ORDERS_PROBE_ID`] (`crates/script-runner/tests/parity/strategy_orders.py`,
//! installed by the harness), its Pine twin saved as a tenant script, and,
//! on the Rust Market service, its Rust twin [`ORDERS_WASM_ID`] (the
//! `guest-strategy-orders` Wasm module the harness builds). Over the same
//! bars all of them must fill alike and report alike. The Python Market
//! service does not load Wasm modules, so the Rust leg runs on the Rust
//! service only.

use crate::support::q;
use joseph_system_tests::config::{Implementation, implementations_from_env};
use joseph_system_tests::{
    Api, MOCK_BTC, ORDERS_PINE_SOURCE, ORDERS_PROBE_ID, ORDERS_WASM_ID, session,
};
use serde_json::{Value, json};

/// Five minutes in milliseconds, the bar length of the runs.
const FIVE_MINUTES_MS: i64 = 300_000;

/// Runs `script_id` with `body` and returns the 200 result.
fn run(market: &Api, script_id: &str, body: &Value) -> Value {
    market
        .post(&format!("/v1/scripts/{script_id}/run"), body)
        .expect_json(&[200])
}

/// Returns `report` without its Properties tab, which names each
/// language's own inputs.
fn without_properties(report: &Value) -> Value {
    let mut report = report.clone();
    if let Some(object) = report.as_object_mut() {
        object.remove("properties");
    }
    report
}

/// Asserts that the strategy results `left` and `right` filled and reported
/// alike.
fn assert_same_run(label: &str, left: &Value, right: &Value) {
    assert_eq!(
        left["strategy"]["fills"], right["strategy"]["fills"],
        "{label}: fills"
    );
    assert_eq!(
        left["strategy"]["pending"], right["strategy"]["pending"],
        "{label}: waiting orders"
    );
    assert_eq!(
        without_properties(&left["strategy"]["report"]),
        without_properties(&right["strategy"]["report"]),
        "{label}: Strategy Report"
    );
    for field in ["fills", "trades", "orders", "position_size", "metrics"] {
        assert_eq!(left[field], right[field], "{label}: {field}");
    }
}

/// Checks that a Python SDK strategy, its Pine twin and (on the Rust
/// service) its Rust twin fill and report alike, that declared properties
/// and run overrides reach the Report, that the previously Pine-only
/// properties now run, and that a strategy written for the original API
/// gets a Report too.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_sdk_strategies_share_the_broker_and_report() {
    let Some(s) = session() else { return };
    let market = s.market();
    let first = run(
        &market,
        ORDERS_PROBE_ID,
        &json!({"instrument_id": MOCK_BTC, "tf": "5m", "limit": 400}),
    );
    let last_start = first["bar_closes"]
        .as_object()
        .expect("bar_closes")
        .keys()
        .filter_map(|start| start.parse::<i64>().ok())
        .max()
        .expect("closed bars");
    // Every run below reads the same closed bars.
    let body = json!({
        "instrument_id": MOCK_BTC, "tf": "5m", "limit": 400,
        "to_ms": last_start + FIVE_MINUTES_MS,
    });
    let python = run(&market, ORDERS_PROBE_ID, &body);
    s.validate("python-scripts.schema.json", "ScriptResult", &python);
    let report = &python["strategy"]["report"];
    assert!(report["all"].is_object(), "{python}");
    assert_eq!(report["properties"]["props"]["pyramiding"], 2, "{report}");
    assert_eq!(
        report["properties"]["props"]["qty_type"], "percent_of_equity",
        "{report}"
    );
    assert_eq!(
        python["strategy"]["fills"].as_array().map(Vec::len),
        python["fills"].as_array().map(Vec::len),
        "the summary fills are the broker's"
    );
    assert!(python["metrics"]["net_profit"].is_number(), "{python}");

    market
        .post(
            "/v1/scripts",
            &json!({"script_id": "sys-orders", "kind": "strategy", "name": "sys-orders",
                    "source": ORDERS_PINE_SOURCE, "language": "pine"}),
        )
        .expect_json(&[201, 409]);
    let pine = run(&market, "sys-orders", &body);
    assert_same_run("Python against Pine", &python, &pine);

    let mut overridden_body = body.clone();
    overridden_body["strategy_properties"] = json!({"pyramiding": 1, "commission_value": 0.1});
    let overridden = run(&market, ORDERS_PROBE_ID, &overridden_body);
    let props = &overridden["strategy"]["report"]["properties"]["props"];
    assert_eq!(props["pyramiding"], 1, "{props}");
    assert_eq!(props["commission_value"], 0.1, "{props}");

    let mut accepted = body.clone();
    accepted["strategy_properties"] = json!({"calc_on_order_fills": true});
    let reply = market
        .post(&format!("/v1/scripts/{ORDERS_PROBE_ID}/run"), &accepted)
        .expect_json(&[200]);
    assert_eq!(
        reply["strategy"]["report"]["properties"]["props"]["calc_on_order_fills"],
        json!(true)
    );

    let legacy = run(
        &market,
        "builtin:ema-trend-long",
        &json!({"instrument_id": MOCK_BTC, "tf": "5m", "limit": 500,
                "inputs": {"require_flow": false}}),
    );
    assert!(legacy["strategy"]["report"]["all"].is_object(), "{legacy}");

    let market_engine = implementations_from_env()
        .map(|(market, _)| market)
        .unwrap_or(Implementation::Python);
    if market_engine == Implementation::Rust {
        let catalog = market
            .get("/v1/scripts/catalog", &q(&[("kind", "strategy")]))
            .expect_json(&[200]);
        let listed = catalog["scripts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["script_id"] == ORDERS_WASM_ID)
            .unwrap_or_else(|| panic!("no {ORDERS_WASM_ID} in {catalog}"));
        assert_eq!(listed["strategy"]["pyramiding"], 2, "{listed}");
        let rust = run(&market, ORDERS_WASM_ID, &body);
        assert_same_run("Rust against Python", &rust, &python);
    }
}
