// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Golden snapshot replay for the aggregate bundle: the committed request
//! fixture must reproduce the committed golden bundle at 1e-9 relative
//! tolerance, and the snapshot must carry the hand-computed reconciliation
//! documented in fixtures/NOTES.md — headline net P&L 230 equals the
//! per-symbol sum, every contribution and breakdown dimension, the daily
//! P&L sum and the pooled-equity change, with tag counts summing to the
//! trade list.

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

const DAY0_MS: i64 = 1_780_272_000_000;
const DAY_MS: i64 = 86_400_000;
/// Relative tolerance for float comparison, tighter than the analytics
/// parity suite's 1e-8 because both sides run this crate's own code.
const TOL: f64 = 1e-9;

/// The committed fixtures directory.
fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

/// Loads and parses one committed fixture.
fn fixture(name: &str) -> Value {
    let raw = fs::read_to_string(fixtures_dir().join(name))
        .unwrap_or_else(|e| panic!("fixture {name} unreadable: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("fixture {name} unparseable: {e}"))
}

/// Runs the committed request fixture through the public entry point.
fn compute_bundle() -> Value {
    let request = fs::read_to_string(fixtures_dir().join("multi_snapshot_request.json"))
        .expect("request fixture unreadable");
    let out = joseph_backtest_multi::bundle::multi_bundle_json(&request);
    serde_json::from_str(&out).expect("bundle output unparseable")
}

/// True when `actual` matches `expected` within the relative tolerance.
fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= TOL * expected.abs().max(1.0)
}

/// Reads one float field, failing loudly when it is missing.
fn num_at(value: &Value, key: &str) -> f64 {
    value[key]
        .as_f64()
        .unwrap_or_else(|| panic!("{key} missing or not a number"))
}

/// Deep-compares the computed bundle against the recorded golden, allowing
/// relative float drift and requiring exact equality everywhere else.
fn assert_close(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Number(a), Value::Number(b)) => {
            let a = a.as_f64().expect("number");
            let b = b.as_f64().expect("number");
            let scale = a.abs().max(b.abs()).max(1.0);
            assert!(
                (a - b).abs() / scale <= TOL,
                "{path}: recorded {b}, computed {a}"
            );
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: element count");
            for (i, (xi, yi)) in x.iter().zip(y.iter()).enumerate() {
                assert_close(xi, yi, &format!("{path}[{i}]"));
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: key count");
            for (key, xv) in x {
                let yv = y
                    .get(key)
                    .unwrap_or_else(|| panic!("{path}.{key}: missing from the computed bundle"));
                assert_close(xv, yv, &format!("{path}.{key}"));
            }
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}

/// The committed golden bundle and a fresh computation agree everywhere.
#[test]
fn golden_snapshot_matches_the_committed_bundle() {
    let golden = fixture("multi_snapshot_golden.json");
    assert_close(&compute_bundle(), &golden, "bundle");
}

/// The snapshot carries the hand-computed reconciliation documented in
/// fixtures/NOTES.md.
#[test]
fn golden_snapshot_reconciles_by_hand_computation() {
    let bundle = compute_bundle();

    // Headline: 7 trades (5 closed, 2 open marks), 4 wins, 3 losses,
    // net 100 - 50 + 30 + 75 - 25 + 120 - 20 = 230.
    assert_eq!(bundle["headline"]["instruments"], json!(3));
    assert_eq!(bundle["headline"]["trades"], json!(7));
    assert_eq!(bundle["headline"]["wins"], json!(4));
    assert_eq!(bundle["headline"]["losses"], json!(3));
    assert!(close(num_at(&bundle["headline"], "net_pnl"), 230.0));

    // Per-symbol sum and every contribution/breakdown dimension sum to the
    // headline: BTC 80 + AAPL 50 + ETH 100.
    let symbols = bundle["per_symbol"].as_array().expect("per_symbol rows");
    assert_eq!(symbols.len(), 3);
    let per_symbol_sum: f64 = symbols.iter().map(|s| num_at(s, "net_pnl")).sum();
    assert!(close(per_symbol_sum, 230.0));
    for section in ["symbols", "sectors", "venues"] {
        let rows = bundle["contributions"][section]
            .as_array()
            .unwrap_or_else(|| panic!("contributions.{section}"));
        let sum: f64 = rows.iter().map(|r| num_at(r, "net_pnl")).sum();
        assert!(close(sum, 230.0), "contributions.{section} summed {sum}");
    }
    for dim in ["by_asset_class", "by_venue", "by_market_type"] {
        let rows = bundle["breakdown"][dim]
            .as_array()
            .unwrap_or_else(|| panic!("breakdown.{dim}"));
        let sum: f64 = rows.iter().map(|r| num_at(r, "net_pnl")).sum();
        assert!(close(sum, 230.0), "breakdown.{dim} summed {sum}");
    }

    // Daily P&L: the pooled equity moves +100, +145, -5, -10 per day and
    // sums to the same 230.
    let daily = bundle["breakdown"]["daily_pnl"]
        .as_array()
        .expect("daily_pnl");
    let expected_daily = [
        ("2026-06-02", 100.0),
        ("2026-06-03", 145.0),
        ("2026-06-04", -5.0),
        ("2026-06-05", -10.0),
    ];
    assert_eq!(daily.len(), expected_daily.len());
    for (row, (key, pnl)) in daily.iter().zip(expected_daily) {
        assert_eq!(row["key"], json!(key));
        assert!(close(num_at(row, "pnl"), pnl));
    }
    let daily_sum: f64 = daily.iter().map(|r| num_at(r, "pnl")).sum();
    assert!(close(daily_sum, 230.0));

    // Pooled equity: 42500 at the first daily point, 42730 at the last,
    // change 230, no stride sampling.
    let pooled = &bundle["pooled_equity"];
    assert_eq!(pooled["truncated"], json!(false));
    let points = pooled["points"].as_array().expect("pooled points");
    assert_eq!(points.len(), 5);
    assert_eq!(points[0][0], json!(DAY0_MS));
    assert!(close(points[0][1].as_f64().expect("equity"), 42500.0));
    let last = points.last().expect("last point");
    assert_eq!(last[0], json!(DAY0_MS + 4 * DAY_MS));
    assert!(close(last[1].as_f64().expect("equity"), 42730.0));

    // Tags: exit reasons cover all 7 trades (the 2 open marks carry the
    // empty tag); directions split 5 long / 2 short.
    let reasons = bundle["tags"]["by_exit_reason"]
        .as_array()
        .expect("by_exit_reason");
    let reason_sum: u64 = reasons
        .iter()
        .map(|r| r["count"].as_u64().expect("count"))
        .sum();
    assert_eq!(reason_sum, 7);
    for (tag, count) in [
        ("signal", 3u64),
        ("", 2),
        ("margin_call", 1),
        ("reverse", 1),
    ] {
        let row = reasons
            .iter()
            .find(|r| r["tag"] == json!(tag))
            .unwrap_or_else(|| panic!("exit tag {tag:?} missing"));
        assert_eq!(row["count"], json!(count), "exit tag {tag:?}");
    }
    let directions = bundle["tags"]["by_direction"]
        .as_array()
        .expect("by_direction");
    for (tag, count) in [("long", 5u64), ("short", 2)] {
        let row = directions
            .iter()
            .find(|r| r["tag"] == json!(tag))
            .unwrap_or_else(|| panic!("direction {tag:?} missing"));
        assert_eq!(row["count"], json!(count), "direction {tag:?}");
    }

    // Leaderboard on net P&L: ETH (100) best, AAPL (50) worst.
    let net = bundle["leaderboard"]
        .as_array()
        .expect("leaderboard")
        .iter()
        .find(|e| e["metric"] == "net_pnl")
        .unwrap_or_else(|| panic!("net_pnl ranking missing"))
        .clone();
    assert_eq!(net["best"]["instrument_id"], json!("bybit:perp:ETHUSD"));
    assert!(close(num_at(&net["best"], "value"), 100.0));
    assert_eq!(net["worst"]["instrument_id"], json!("nasdaq:stock:AAPL"));
    assert!(close(num_at(&net["worst"], "value"), 50.0));
}
