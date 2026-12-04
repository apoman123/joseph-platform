// SPDX-License-Identifier: AGPL-3.0-only
//! Port of `system-tests/tests/test_end_to_end_signal_system.py`: strategy
//! activation → signal → execution forwarder → order.
//!
//! The probe plugin strategy ([`PROBE_ID`], loaded through the
//! `joseph.scripts` entry-point group) is activated in PAPER mode on the
//! DEMO venue and bound to a PAPER deployment. It queues exactly one long
//! entry on the first 1m bar starting at or after the next minute, so the
//! market engine's activation loop must signal it when that bar closes,
//! forward it to the execution engine, and the execution engine must create
//! exactly one sized paper order.

use std::thread;
use std::time::{Duration, Instant};

use joseph_system_tests::clock::now_ms;
use joseph_system_tests::{Api, MOCK_BTC, PAPER, PROBE_ID, session};
use serde_json::{Value, json};

use crate::support::q;

/// Binds a PAPER deployment with a fixed 0.002 quantity to `version_id`.
fn deploy(execution: &Api, version_id: &str) {
    execution
        .post(
            "/v1/deployments",
            &json!({
                "strategy_version_id": version_id,
                "account_id": PAPER,
                "mode": "PAPER",
                "limits": {
                    "max_notional": "50000",
                    "max_open_positions": 5,
                    "max_daily_loss": "5000",
                    "allowed_instruments": [MOCK_BTC],
                    "max_leverage": "5",
                },
                "sizing": {"model": "FIXED_QTY", "fixed_qty": "0.002"},
            }),
        )
        .expect_json(&[200, 201]);
}

/// Checks that the entry-point plugin is listed next to the built-in strategies.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_probe_catalog_entry_is_a_plugin_strategy() {
    let Some(s) = session() else { return };
    let listing = s
        .market()
        .get("/v1/scripts/catalog", &q(&[("kind", "strategy")]))
        .expect_json(&[200]);
    let rows: Vec<&Value> = listing["scripts"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let row = |id: &str| rows.iter().find(|row| row["script_id"] == id).copied();
    let probe = row(PROBE_ID).unwrap_or_else(|| panic!("no {PROBE_ID} in {listing}"));
    assert_eq!(probe["origin"], "plugin");
    assert_eq!(probe["source_available"], false);
    for id in [
        "builtin:ema-trend-long",
        "builtin:rsi-reversion-short",
        "builtin:pivot-bounce-long",
    ] {
        assert!(row(id).is_some(), "no {id} in the catalog");
    }
}

/// Checks that a live entry on a newly closed bar becomes exactly one paper order.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_activation_signal_becomes_one_paper_order() {
    let Some(s) = session() else { return };
    let market = s.market();
    let execution = s.execution();
    let after_ms = (now_ms() / 60_000 + 1) * 60_000;
    let activation = market
        .post(
            "/v1/strategy-activations",
            &json!({
                "script_id": PROBE_ID,
                "instrument_ids": [MOCK_BTC],
                "tf": "1m",
                "mode": "PAPER",
                "inputs": {"after_ms": after_ms},
                "history_bars": 50,
            }),
        )
        .expect_json(&[201]);
    s.validate(
        "python-scripts.schema.json",
        "StrategyActivation",
        &activation,
    );
    let version_id = activation["strategy_version_id"]
        .as_str()
        .expect("strategy_version_id")
        .to_owned();
    assert!(
        version_id.starts_with(&format!("{PROBE_ID}:v")),
        "{version_id}"
    );
    deploy(&execution, &version_id);

    let deadline = Instant::now() + Duration::from_secs(200);
    let mut signals: Vec<Value> = Vec::new();
    let mut orders: Vec<Value> = Vec::new();
    while Instant::now() < deadline {
        signals = market
            .get(
                "/v1/signals",
                &q(&[("strategy_id", PROBE_ID), ("limit", "50")]),
            )
            .expect_json(&[200])["signals"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        orders = execution
            .get("/v1/orders", &q(&[("account_id", PAPER)]))
            .expect_json(&[200])["orders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|o| o["strategy_version_id"] == version_id.as_str() && o["role"] == "PRIMARY")
            .cloned()
            .collect();
        if !signals.is_empty() && !orders.is_empty() {
            break;
        }
        thread::sleep(Duration::from_secs(2));
    }
    let activation_id = activation["activation_id"].as_str().expect("activation id");
    market.post_empty(&format!("/v1/strategy-activations/{activation_id}/pause"));
    assert!(
        !signals.is_empty(),
        "activation produced no signal for a newly closed bar"
    );
    assert_eq!(signals.len(), 1, "{signals:?}");
    let signal = &signals[0];
    s.validate("signal.schema.json", "Signal", signal);
    assert_eq!(signal["kind"], "ENTRY_CONFIRMED");
    assert_eq!(signal["direction"], "LONG");
    assert_eq!(signal["mode"], "PAPER");
    assert!(signal["bar_start_ms"].as_i64().expect("bar_start_ms") >= after_ms);
    assert_eq!(signal["strategy_version_id"], version_id.as_str());
    assert!(!signal["stop_price"].is_null(), "{signal}");
    assert_eq!(orders.len(), 1, "{orders:?}");
    assert_eq!(orders[0]["signal_id"], signal["signal_id"]);
    assert!(
        orders[0]["quantity_base"] == "0.002" || orders[0]["quantity_base"] == "0.0020",
        "{}",
        orders[0]
    );
}

/// Checks that a built-in PAPER activation passes an evaluation without errors.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_builtin_strategy_activation_evaluates_cleanly() {
    let Some(s) = session() else { return };
    let market = s.market();
    let mut body = market
        .post(
            "/v1/strategy-activations",
            &json!({
                "script_id": "builtin:ema-trend-long",
                "instrument_ids": [MOCK_BTC],
                "tf": "1m",
                "mode": "PAPER",
                "history_bars": 200,
            }),
        )
        .expect_json(&[201]);
    let activation_id = body["activation_id"]
        .as_str()
        .expect("activation id")
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline && body["last_checked_ms"].is_null() {
        thread::sleep(Duration::from_secs(1));
        body = market
            .get(&format!("/v1/strategy-activations/{activation_id}"), &[])
            .expect_json(&[200]);
    }
    assert!(!body["last_checked_ms"].is_null(), "{body}");
    assert!(body["last_error"].is_null(), "{body}");
    let instrument = body["instruments"]
        .get(MOCK_BTC)
        .unwrap_or_else(|| panic!("no {MOCK_BTC} state in {body}"));
    assert!(instrument["last_error"].is_null(), "{body}");
    let listing = market
        .get("/v1/strategy-activations", &[])
        .expect_json(&[200]);
    s.validate(
        "python-scripts.schema.json",
        "StrategyActivationList",
        &listing,
    );
    assert_eq!(
        market
            .delete(&format!("/v1/strategy-activations/{activation_id}"))
            .status,
        204
    );
}
