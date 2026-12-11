// SPDX-License-Identifier: MIT
//! Port of `system-tests/tests/test_market_system.py`: the market engine
//! running as a real process.

use joseph_system_tests::{MOCK_BTC, TENANT_A, session};
use serde_json::json;

use crate::support::{instrument_ids, q, run_scan};

/// The Rust built-in indicators, listed first under OpenTern's ids.
const RUST_INDICATORS: usize = 102;
/// The Python built-in indicators listed after them, in catalog order.
const PYTHON_INDICATORS: [&str; 3] = [
    "builtin:anchored_vwap",
    "builtin:regression_channel",
    "builtin:volume_delta",
];

/// Checks that health is green and metrics are in Prometheus text format.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_health_and_metrics() {
    let Some(s) = session() else { return };
    let market = s.market();
    assert_eq!(market.get("/health", &[]).status, 200);
    let metrics = market.get("/metrics", &[]);
    assert_eq!(metrics.status, 200);
    assert!(metrics.text.contains("# TYPE"), "{}", metrics.text);
}

/// Checks that the venue list validates and includes the DEMO venue.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_venues_report_capabilities_and_health() {
    let Some(s) = session() else { return };
    let body = s.market().get("/v1/venues", &[]).expect_json(&[200]);
    s.validate("market.schema.json", "VenueStatusList", &body);
    let venues: Vec<_> = body["venues"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| v["capabilities"]["venue"].clone())
        .collect();
    assert!(venues.contains(&json!("mock")), "{venues:?}");
}

/// Checks that instrument search returns venue-qualified ids, DEMO BTC among them.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_instrument_search_is_venue_scoped() {
    let Some(s) = session() else { return };
    let body = s
        .market()
        .get("/v1/instruments", &q(&[("q", "BTC")]))
        .expect_json(&[200]);
    s.validate("market.schema.json", "InstrumentList", &body);
    let ids = instrument_ids(&body["instruments"]);
    assert!(ids.iter().any(|id| id == MOCK_BTC), "{ids:?}");
    assert!(ids.iter().all(|id| id.contains(':')), "{ids:?}");
}

/// Checks that candles validate, are ordered, and only the newest may be open.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_candles_have_provenance_and_finality() {
    let Some(s) = session() else { return };
    let body = s
        .market()
        .get(
            "/v1/candles",
            &q(&[("instrument_id", MOCK_BTC), ("tf", "5m"), ("limit", "300")]),
        )
        .expect_json(&[200]);
    s.validate("market.schema.json", "CandleBatch", &body);
    let candles = body["candles"].as_array().expect("candles array");
    assert!(candles.len() >= 100, "{} candles", candles.len());
    let starts: Vec<i64> = candles
        .iter()
        .map(|c| c["start_ms"].as_i64().expect("start_ms"))
        .collect();
    assert!(
        starts.windows(2).all(|pair| pair[0] < pair[1]),
        "{starts:?}"
    );
    assert!(candles.iter().all(|c| c["feed_state"] == "DEMO"));
    assert!(
        candles[..candles.len() - 1]
            .iter()
            .all(|c| c["is_final"] == true)
    );
}

/// Checks that snapshot and order book conform and built-in filters scan in process.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_snapshot_orderbook_and_builtin_filter_scan() {
    let Some(s) = session() else { return };
    let market = s.market();
    let snap = market
        .get("/v1/market/snapshot", &q(&[("instrument_id", MOCK_BTC)]))
        .expect_json(&[200]);
    s.validate("market.schema.json", "MarketSnapshot", &snap);
    let book = market
        .get(
            "/v1/market/orderbook",
            &q(&[("instrument_id", MOCK_BTC), ("depth", "20")]),
        )
        .expect_json(&[200]);
    s.validate("market.schema.json", "OrderBook", &book);
    let job = run_scan(
        &market,
        "mock",
        Some("perp"),
        json!([
            {"script_id": "builtin:liquidity-qualification"},
            {
                "script_id": "builtin:price",
                "inputs": {"operator": "above", "value": 0},
            },
        ]),
    );
    assert!(
        instrument_ids(&job["matches"])
            .iter()
            .any(|id| id == MOCK_BTC),
        "{job}"
    );
    for row in job["matches"].as_array().into_iter().flatten() {
        s.validate("market.schema.json", "MarketSnapshot", &row["snapshot"]);
    }
}

/// Checks that bad input yields a contract ErrorResponse, not a stack trace.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_unknown_instrument_returns_contract_error() {
    let Some(s) = session() else { return };
    let response = s.market().get(
        "/v1/candles",
        &q(&[("instrument_id", "BTCUSDT"), ("tf", "5m")]),
    );
    let body = response.expect_json(&[404, 422]);
    s.validate("common.schema.json", "ErrorResponse", &body);
}

/// Checks that the Rust built-ins come first and default studies run in a batch.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_builtin_indicator_catalog_and_default_studies() {
    let Some(s) = session() else { return };
    let market = s.market();
    let catalog = market
        .get("/v1/scripts/catalog", &q(&[("kind", "indicator")]))
        .expect_json(&[200]);
    s.validate("python-scripts.schema.json", "CatalogList", &catalog);
    let ids: Vec<&str> = catalog["scripts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|script| script["script_id"].as_str())
        .collect();
    let count = RUST_INDICATORS + PYTHON_INDICATORS.len();
    assert!(ids.len() >= count, "{ids:?}");
    assert_eq!(ids[RUST_INDICATORS..count], PYTHON_INDICATORS);
    assert!(
        ids[..RUST_INDICATORS].contains(&"builtin:supertrend"),
        "{ids:?}"
    );
    assert_eq!(
        catalog["aliases"]["builtin:pivot_points"]["script_id"],
        "builtin:pivots_std"
    );
    assert_eq!(
        catalog["aliases"]["builtin:rust-ema"]["script_id"],
        "builtin:ema"
    );
    let body = market
        .post(
            "/v1/scripts/run-batch",
            &json!({
                "instrument_id": MOCK_BTC,
                "tf": "5m",
                "limit": 2000,
                "include_open": true,
                "runs": [
                    {"script_id": "builtin:ema"},
                    {"script_id": "builtin:volume_delta"},
                    {"script_id": "builtin:pivot_points"},
                ],
            }),
        )
        .expect_json(&[200]);
    s.validate("python-scripts.schema.json", "ScriptBatchResult", &body);
    let results = body["results"].as_array().expect("results");
    assert!(
        results.iter().all(|entry| entry["error"].is_null()),
        "{body}"
    );
    let pivots = &results[2]["result"];
    assert!(
        pivots["visuals"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|visual| visual["kind"] == "line"),
        "{pivots}"
    );
}

/// Checks that a built-in strategy backtests, activates, pauses, resumes and deletes.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_strategy_backtest_and_activation_lifecycle() {
    let Some(s) = session() else { return };
    let market = s.market();
    let body = market
        .post(
            "/v1/scripts/builtin:ema-trend-long/run",
            &json!({
                "instrument_id": MOCK_BTC,
                "tf": "5m",
                "limit": 500,
                "inputs": {"require_flow": false},
            }),
        )
        .expect_json(&[200]);
    s.validate("python-scripts.schema.json", "ScriptResult", &body);
    assert_eq!(body["kind"], "strategy");
    assert_eq!(body["version"].as_i64(), Some(0));
    let trade_count = body["metrics"]["trade_count"]
        .as_f64()
        .unwrap_or_else(|| panic!("no numeric metrics.trade_count in {body}"));
    let trades = body["trades"].as_array().expect("trades").len();
    assert!(
        trades as f64 >= trade_count,
        "{trades} trades < {trade_count}"
    );
    assert!(
        body["orders"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|o| o["action"] == "long" || o["action"] == "close"),
        "{body}"
    );
    let activation = market
        .post(
            "/v1/strategy-activations",
            &json!({
                "script_id": "builtin:ema-trend-long",
                "instrument_ids": [MOCK_BTC],
                "tf": "5m",
                "mode": "ALERT_ONLY",
            }),
        )
        .expect_json(&[201]);
    s.validate(
        "python-scripts.schema.json",
        "StrategyActivation",
        &activation,
    );
    assert_eq!(activation["state"], "ACTIVE");
    let id = activation["activation_id"].as_str().expect("activation_id");
    let paused = market
        .post_empty(&format!("/v1/strategy-activations/{id}/pause"))
        .json();
    assert_eq!(paused["state"], "PAUSED");
    let resumed = market
        .post_empty(&format!("/v1/strategy-activations/{id}/resume"))
        .json();
    assert_eq!(resumed["state"], "ACTIVE");
    assert_eq!(
        market
            .delete(&format!("/v1/strategy-activations/{id}"))
            .status,
        204
    );
}

/// Checks that AUTO_LIVE activation is refused with 409 TRADE_MODE_DISABLED.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_auto_live_cannot_be_activated_from_market_engine() {
    let Some(s) = session() else { return };
    let market = s.market();
    let body = market
        .post(
            "/v1/strategy-activations",
            &json!({
                "script_id": "builtin:ema-trend-long",
                "instrument_ids": [MOCK_BTC],
                "tf": "5m",
                "mode": "AUTO_LIVE",
            }),
        )
        .expect_json(&[409]);
    s.validate("common.schema.json", "ErrorResponse", &body);
    assert_eq!(body["code"], "TRADE_MODE_DISABLED");
    let activations = market
        .get("/v1/strategy-activations", &[])
        .expect_json(&[200]);
    assert!(
        activations["activations"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|a| a["mode"] != "AUTO_LIVE")
    );
}

/// Checks that the signal history validates and holds only tenant A's signals.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_signals_are_tenant_scoped() {
    let Some(s) = session() else { return };
    let body = s
        .market()
        .get("/v1/signals", &q(&[("limit", "50")]))
        .expect_json(&[200]);
    s.validate("signal.schema.json", "SignalList", &body);
    assert!(
        body["signals"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|signal| signal["tenant_id"] == TENANT_A),
        "{body}"
    );
}

/// Checks that a Terminal workspace set saves, reads back with its revision
/// and stays with its user: tenant B and anonymous callers never see it.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_terminal_workspace_sets_are_per_user() {
    let Some(s) = session() else { return };
    let market = s.market();
    let path = "/v1/terminal/workspaces";
    let before = market.get(path, &[]).expect_json(&[200]);
    let revision = before["revision"].as_i64().expect("revision");
    let set = json!({
        "schema_version": 1,
        "workspaces": [{"name": "System test", "panes": [MOCK_BTC]}],
        "active": 0,
    });
    let saved = market
        .put_with(path, &json!({"workspace_set": set}), &[])
        .expect_json(&[200]);
    assert_eq!(saved["workspace_set"], set, "{saved}");
    assert_eq!(saved["revision"], revision + 1, "{saved}");
    assert!(saved["updated_at_ms"].as_i64().is_some_and(|ms| ms > 0));
    assert_eq!(market.get(path, &[]).expect_json(&[200]), saved);
    let other = s.market_b().get(path, &[]).expect_json(&[200]);
    assert_ne!(other["workspace_set"], set, "{other}");
    assert_eq!(s.anonymous_market().get(path, &[]).status, 401);
    let refused = market.put_with(
        path,
        &json!({"workspace_set": {"schema_version": 1, "workspaces": []}}),
        &[],
    );
    assert_eq!(refused.status, 422, "{}", refused.text);
    assert_eq!(
        refused.json()["field_errors"],
        json!([{
            "field": "body.workspace_set.workspaces",
            "message": "must be an array of 1 to 50 objects",
        }])
    );
    assert_eq!(market.get(path, &[]).expect_json(&[200]), saved);
}
