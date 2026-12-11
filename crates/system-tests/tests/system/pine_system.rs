// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pine scripts on the running Market service (Python or Rust): a tenant
//! library, an indicator that imports it and reads another symbol and a
//! higher timeframe, a strategy with its Strategy Report, a filter scan and
//! diagnostics with line and column. Both services run the same engine, so
//! the same requests must succeed on either.

use joseph_system_tests::{Api, MOCK_BTC, session};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// A tenant Pine library.
const LIBRARY: &str = "//@version=6\nlibrary(\"sys_math\")\n\
                       export spread(float a, float b) => a - b\n";

/// A Pine indicator using the library, `request.security` and drawings.
const INDICATOR: &str = "//@version=6\nindicator(\"Sys Pine\", overlay=true)\n\
                         import sys/sys_math/1 as m\n\
                         length = input.int(14, \"Length\", minval=1)\n\
                         basis = ta.ema(close, length)\n\
                         plot(basis, \"Basis\", color=close > basis ? color.green : color.red)\n\
                         plot(request.security(syminfo.tickerid, \"15\", close), \"Close 15m\")\n\
                         plot(request.security(\"mock:perp:ETHUSD\", \"5\", close), \"ETH\")\n\
                         plot(m.spread(high, low), \"Range\", display=display.data_window)\n\
                         alertcondition(ta.cross(close, basis), \"Cross\", \"{{ticker}} crossed\")\n\
                         if barstate.islast\n    label.new(bar_index, high, \"last\")\n";

/// A Pine strategy.
const STRATEGY: &str = "//@version=6\nstrategy(\"Sys Cross\")\n\
                        f = ta.ema(close, 5)\ns = ta.ema(close, 13)\n\
                        if ta.crossover(f, s)\n    strategy.entry(\"L\", strategy.long)\n\
                        if ta.crossunder(f, s)\n    strategy.close(\"L\")\nplot(f)\n";

/// A Pine filter that matches every symbol.
const FILTER: &str = "//@version=6\nindicator(\"Sys Filter\")\nplot(close > 0 ? 1 : 0)\n";

/// Returns a Pine `ScriptInput` body.
fn pine(script_id: &str, kind: &str, source: &str) -> Value {
    json!({"script_id": script_id, "kind": kind, "name": script_id,
           "source": source, "language": "pine"})
}

/// Saves a Pine script, accepting an existing one from an earlier run on
/// the same stack.
fn save(market: &Api, body: &Value) {
    market.post("/v1/scripts", body).expect_json(&[201, 409]);
}

/// Checks Pine validation, runs, libraries, requests and strategies.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_pine_scripts_compile_and_run() {
    let Some(s) = session() else { return };
    let market = s.market();
    let broken = market
        .post(
            "/v1/scripts/validate",
            &pine(
                "sys-broken",
                "indicator",
                "//@version=6\nindicator(\"b\")\nplot(+)\n",
            ),
        )
        .expect_json(&[422]);
    assert_eq!(broken["diagnostics"][0]["line"], 3, "{broken}");
    save(&market, &pine("sys-math", "library", LIBRARY));
    let validated = market
        .post(
            "/v1/scripts/validate",
            &pine("sys-pine", "indicator", INDICATOR),
        )
        .expect_json(&[200]);
    s.validate("python-scripts.schema.json", "ScriptValidation", &validated);
    assert_eq!(validated["inputs"]["length"]["type"], "int", "{validated}");
    save(&market, &pine("sys-pine", "indicator", INDICATOR));
    let run = json!({"instrument_id": MOCK_BTC, "tf": "5m", "limit": 300});
    let result = market
        .post("/v1/scripts/sys-pine/run", &run)
        .expect_json(&[200]);
    s.validate("python-scripts.schema.json", "ScriptResult", &result);
    let names: Vec<&str> = result["plots"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|plot| plot["name"].as_str())
        .collect();
    assert_eq!(names, ["Basis", "Close 15m", "ETH", "Range"], "{result}");
    for plot in result["plots"].as_array().into_iter().flatten() {
        assert!(
            plot["points"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|point| point["value"].is_number()),
            "{plot}"
        );
    }
    assert!(
        result["visuals"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|visual| visual["kind"] == "label")
    );
    save(&market, &pine("sys-cross", "strategy", STRATEGY));
    let strategy = market
        .post("/v1/scripts/sys-cross/run", &run)
        .expect_json(&[200]);
    s.validate("python-scripts.schema.json", "ScriptResult", &strategy);
    assert!(
        strategy["pine"]["strategy"]["report"]["all"].is_object(),
        "{strategy}"
    );
}

/// Checks a Pine filter in a scan of the DEMO perpetuals.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_pine_filter_scans() {
    let Some(s) = session() else { return };
    let market = s.market();
    save(&market, &pine("sys-filter", "filter", FILTER));
    let job = market
        .post(
            "/v1/scripts/sys-filter/scan",
            &json!({"venue": "mock", "market_type": "perp", "max_symbols": 2,
                    "history_bars": 50, "tf": "5m"}),
        )
        .expect_json(&[202]);
    let path = format!(
        "/v1/script-scans/{}",
        job["job_id"].as_str().expect("job id")
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut state = job;
    while matches!(state["status"].as_str(), Some("pending" | "running")) {
        assert!(Instant::now() < deadline, "scan did not finish: {state}");
        std::thread::sleep(Duration::from_millis(200));
        state = market.get(&path, &[]).expect_json(&[200]);
    }
    assert_eq!(state["status"], "complete", "{state}");
    assert_eq!(
        state["matches"].as_array().map(Vec::len),
        Some(2),
        "{state}"
    );
}
