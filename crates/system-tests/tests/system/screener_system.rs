// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The screener on the running Market service (Python or Rust): a generic
//! Pine RSI study's outputs, preset screens with fixed, built-in, Pine
//! plot and Pine alertcondition columns, performance and crossed filters,
//! a retry of unavailable instruments and a saved setup round trip. Both
//! services serve the same API, so the same requests must succeed on
//! either.

use joseph_system_tests::{Api, Session, session};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// A generic Pine RSI study for the Pine Screener.
const RSI_SCREEN: &str = "//@version=6\nindicator(\"Sys RSI screen\")\n\
                          length = input.int(14, \"Length\", minval=1)\n\
                          r = ta.rsi(close, length)\nplot(r, \"RSI\")\n\
                          plot(ta.sma(r, 5), \"RSI MA\", \
                          display = display.data_window + display.pine_screener)\n\
                          plot(close, \"Close\", display = display.all - display.pine_screener)\n\
                          alertcondition(ta.crossover(r, 50), \"RSI up\", \"RSI crossed 50\")\n";

/// Fixed column ids every row carries.
const FIXED: [&str; 10] = [
    "price",
    "change",
    "change_pct",
    "volume",
    "perf_1w",
    "perf_1m",
    "perf_3m",
    "perf_6m",
    "perf_ytd",
    "perf_1y",
];

/// Polls screen `job` until it ends and returns it.
fn finish(market: &Api, job: &Value) -> Value {
    let path = format!("/v1/screens/{}", job["job_id"].as_str().expect("job id"));
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut state = job.clone();
    while matches!(state["status"].as_str(), Some("pending" | "running")) {
        assert!(Instant::now() < deadline, "screen did not finish: {state}");
        std::thread::sleep(Duration::from_millis(200));
        state = market.get(&path, &[]).expect_json(&[200]);
    }
    state
}

/// Runs `body` as a screen and returns the finished, contract-valid job.
fn screen(s: &Session, market: &Api, body: &Value) -> Value {
    let job = market.post("/v1/screens", body).expect_json(&[202]);
    s.validate("screener.schema.json", "ScreenJob", &job);
    let done = finish(market, &job);
    s.validate("screener.schema.json", "ScreenJob", &done);
    assert_eq!(done["status"], "complete", "{done}");
    done
}

/// Screens the DEMO instruments with built-in and Pine Screener columns,
/// a performance filter and a crossed filter, retries an unknown
/// instrument and saves the screen as a setup.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_screener_columns_filters_retry_and_setups() {
    let Some(s) = session() else { return };
    let market = s.market();
    market
        .post(
            "/v1/scripts",
            &json!({"script_id": "sys-rsi-screen", "kind": "indicator",
                    "name": "sys-rsi-screen", "source": RSI_SCREEN, "language": "pine"}),
        )
        .expect_json(&[201, 409]);
    let outputs = market
        .get(
            "/v1/screener/outputs",
            &[("script_id", "sys-rsi-screen".to_owned())],
        )
        .expect_json(&[200]);
    s.validate("screener.schema.json", "ScreenSourceOutputs", &outputs);
    assert_eq!(
        outputs["screener_plots"],
        json!(["RSI", "RSI MA"]),
        "{outputs}"
    );
    assert_eq!(outputs["alertconditions"], json!(["RSI up"]), "{outputs}");
    let presets = market.get("/v1/screener/presets", &[]).expect_json(&[200]);
    s.validate("screener.schema.json", "ScreenPresetList", &presets);

    let columns = json!([
        {"column_id": "rsi", "script_id": "builtin:rsi", "tf": "1h"},
        {"column_id": "rsi_ma", "script_id": "sys-rsi-screen", "plot": "RSI MA", "tf": "1h"},
        {"column_id": "up", "script_id": "sys-rsi-screen", "alertcondition": "RSI up",
         "tf": "1h"},
    ]);
    let body = json!({
        "universe": {"kind": "preset", "preset_id": "demo-perpetuals"},
        "columns": columns,
        "filters": [{"column": "perf_1y", "op": "between", "value": -1000, "value2": 1000}],
    });
    let job = screen(&s, &market, &body);
    assert_eq!(job["total"], 3, "{job}");
    assert_eq!(job["rows"].as_array().map(Vec::len), Some(3), "{job}");
    assert_eq!(job["columns"][1]["language"], "pine", "{job}");
    for row in job["rows"].as_array().into_iter().flatten() {
        let values = &row["values"];
        for column in FIXED {
            assert!(values.get(column).is_some(), "{row}");
        }
        assert!(
            values["price"].as_f64().is_some_and(|price| price > 0.0),
            "{row}"
        );
        let rsi = values["rsi_ma"].as_f64().expect("RSI MA");
        assert!((0.0..=100.0).contains(&rsi), "{row}");
        assert!(matches!(values["up"].as_f64(), Some(value) if value == 0.0 || value == 1.0));
    }
    let crossed = screen(
        &s,
        &market,
        &json!({
            "universe": {"kind": "preset", "preset_id": "demo-perpetuals"},
            "columns": columns,
            "filters": [{"column": "rsi", "op": "crossed_above", "value": 101, "within": 20}],
        }),
    );
    assert_eq!(crossed["rows"], json!([]), "{crossed}");
    assert_eq!(crossed["excluded"], 3, "{crossed}");

    let listed = market
        .post(
            "/v1/watchlists",
            &json!({"name": "Sys screen", "sections": [
                {"instrument_ids": ["mock:perp:BTCUSD", "mock:perp:NOPEUSD"]}]}),
        )
        .expect_json(&[201]);
    let watched = screen(
        &s,
        &market,
        &json!({"universe": {"kind": "watchlist", "watchlist_id": listed["watchlist_id"]}}),
    );
    assert_eq!(
        watched["unavailable"],
        json!([{"instrument_id": "mock:perp:NOPEUSD", "error": "unknown instrument"}]),
        "{watched}"
    );
    let path = format!(
        "/v1/screens/{}/retry",
        watched["job_id"].as_str().expect("job id")
    );
    let retried = market.post(&path, &json!({})).expect_json(&[202]);
    assert_eq!(retried["status"], "running", "{retried}");
    let again = finish(&market, &retried);
    assert_eq!(again["unavailable"], watched["unavailable"], "{again}");
    assert_eq!(again["scanned"], 2, "{again}");

    let saved = market
        .post(
            "/v1/screener-setups",
            &json!({"name": " Sys momentum ", "screen": body,
                    "view": {"sort_column": "perf_1m", "hidden": ["volume"], "mode": "pine"}}),
        )
        .expect_json(&[201]);
    s.validate("screener.schema.json", "ScreenerSetup", &saved);
    assert_eq!(saved["name"], "Sys momentum");
    let setup = format!(
        "/v1/screener-setups/{}",
        saved["setup_id"].as_str().expect("setup id")
    );
    let renamed = market
        .put_with(
            &setup,
            &json!({"name": "Sys weekly", "screen": body, "revision": 1}),
            &[],
        )
        .expect_json(&[200]);
    assert_eq!(renamed["revision"], 2, "{renamed}");
    let stale = market
        .put_with(
            &setup,
            &json!({"name": "Stale", "screen": body, "revision": 1}),
            &[],
        )
        .expect_json(&[409]);
    assert_eq!(stale["code"], "CONFLICT", "{stale}");
    let all = market.get("/v1/screener-setups", &[]).expect_json(&[200]);
    s.validate("screener.schema.json", "ScreenerSetupList", &all);
    assert!(
        all["setups"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|row| row["setup_id"] == saved["setup_id"]),
        "{all}"
    );
    assert_eq!(market.delete(&setup).status, 204);
    market.get(&setup, &[]).expect_json(&[404]);
}
