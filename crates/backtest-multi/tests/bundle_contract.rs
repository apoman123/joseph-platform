// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! End-to-end contract test for the aggregate bundle: one hand-built
//! two-instrument request in, every section out, with the reconciliation
//! invariants the plan pins — contributions and group breakdowns sum to the
//! headline net P&L, tag counts and P&L sum to the trade list, daily P&L
//! sums to the pooled equity change, and the correlation matrix stays
//! symmetric with a unit diagonal.

use serde_json::{Value, json};

const DAY_MS: i64 = 86_400_000;
/// 2026-06-01T00:00:00Z — a Monday.
const DAY0_MS: i64 = 1_780_272_000_000;
const DAY1_MS: i64 = DAY0_MS + DAY_MS;
const DAY2_MS: i64 = DAY0_MS + 2 * DAY_MS;
/// Window end: 2026-06-04T00:00:00Z.
const TO_MS: i64 = DAY0_MS + 3 * DAY_MS;
const TEN_AM_MS: i64 = 10 * 3_600_000;

const A: &str = "binance:spot:BTCUSDT";
const B: &str = "nasdaq:stock:AAPL";

fn sample_request() -> Value {
    json!({
        "from_ms": DAY0_MS,
        "to_ms": TO_MS,
        "periods_per_year": 365.0,
        "rf": 0.0,
        "account_currency": "USD",
        "meta": {"run_id": "contract-test"},
        "instruments": [
            {
                "instrument_id": A,
                "venue": "binance",
                "asset_class": "CRYPTO",
                "market_type": "spot",
                "initial_equity": 10000.0,
                "equity_curve": [[DAY0_MS, 10000.0], [DAY1_MS, 10100.0], [DAY2_MS, 10080.0]],
                "trades": [
                    {"entry_time_ms": DAY0_MS + TEN_AM_MS, "exit_time_ms": DAY1_MS + TEN_AM_MS,
                     "direction": "long", "quantity": 1.0, "entry_price": 100.0,
                     "exit_price": 101.0, "pnl": 100.0, "exit_reason": "signal", "open": false},
                    {"entry_time_ms": DAY1_MS + TEN_AM_MS, "exit_time_ms": DAY2_MS + TEN_AM_MS,
                     "direction": "long", "quantity": 1.0, "entry_price": 101.0,
                     "exit_price": 100.5, "pnl": -50.0, "exit_reason": "margin_call", "open": false},
                    {"entry_time_ms": DAY2_MS + TEN_AM_MS, "exit_time_ms": null,
                     "direction": "short", "quantity": 1.0, "entry_price": 100.5,
                     "exit_price": null, "pnl": 30.0, "exit_reason": "", "open": true}
                ]
            },
            {
                "instrument_id": B,
                "venue": "nasdaq",
                "asset_class": "EQUITY",
                "market_type": "stock",
                "initial_equity": 5000.0,
                "equity_curve": [[DAY0_MS, 5000.0], [DAY1_MS, 5025.0], [DAY2_MS, 5100.0]],
                "trades": [
                    {"entry_time_ms": DAY0_MS + TEN_AM_MS, "exit_time_ms": DAY2_MS + TEN_AM_MS,
                     "direction": "long", "quantity": 10.0, "entry_price": 500.0,
                     "exit_price": 507.5, "pnl": 75.0, "exit_reason": "signal", "open": false}
                ]
            }
        ]
    })
}

/// Runs the full request through the public entry point and parses the
/// contract JSON back.
fn bundle() -> Value {
    let out = joseph_backtest_multi::bundle::multi_bundle_json(&sample_request().to_string());
    serde_json::from_str(&out).expect("bundle JSON must parse")
}

fn f64_at(v: &Value, key: &str) -> f64 {
    v.get(key)
        .and_then(Value::as_f64)
        .unwrap_or_else(|| panic!("missing numeric `{key}` in {v}"))
}

fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() < 1e-9
}

#[test]
fn bundle_carries_every_section() {
    let b = bundle();
    assert!(b.get("error").is_none(), "unexpected error: {b}");
    for key in [
        "meta",
        "headline",
        "pooled_equity",
        "per_symbol",
        "leaderboard",
        "correlation",
        "contributions",
        "breakdown",
        "tags",
        "exposure",
        "open_trades",
        "drawdown",
    ] {
        assert!(b.get(key).is_some(), "missing section `{key}`");
    }
    assert_eq!(b["meta"]["run_id"], json!("contract-test"));
}

#[test]
fn headline_and_per_symbol_reconcile() {
    let b = bundle();
    assert_eq!(b["headline"]["instruments"], json!(2));
    assert_eq!(b["headline"]["trades"], json!(4));
    assert_eq!(b["headline"]["wins"], json!(3));
    assert_eq!(b["headline"]["losses"], json!(1));
    assert!(close(f64_at(&b["headline"], "net_pnl"), 155.0));

    let symbols = b["per_symbol"].as_array().unwrap();
    assert_eq!(symbols.len(), 2);
    let sum: f64 = symbols.iter().map(|s| f64_at(s, "net_pnl")).sum();
    assert!(close(sum, 155.0));

    // A nets 100 - 50 + 30 = 80; B nets 75.
    let net = b["leaderboard"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["metric"] == "net_pnl")
        .expect("net_pnl leaderboard entry");
    assert_eq!(net["best"]["instrument_id"], json!(A));
    assert!(close(f64_at(&net["best"], "value"), 80.0));
    assert_eq!(net["worst"]["instrument_id"], json!(B));
    assert!(close(f64_at(&net["worst"], "value"), 75.0));
}

#[test]
fn contributions_and_breakdowns_reconcile_to_the_headline() {
    let b = bundle();
    let contrib = &b["contributions"];
    let sym_sum: f64 = contrib["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| f64_at(s, "net_pnl"))
        .sum();
    assert!(close(sym_sum, 155.0));

    let sectors = contrib["sectors"].as_array().unwrap();
    assert_eq!(sectors.len(), 2);
    assert_eq!(sectors[0]["key"], json!("CRYPTO"));
    assert!(close(f64_at(&sectors[0], "net_pnl"), 80.0));
    assert_eq!(sectors[1]["key"], json!("EQUITY"));
    assert!(close(f64_at(&sectors[1], "net_pnl"), 75.0));

    let venues = contrib["venues"].as_array().unwrap();
    assert_eq!(venues[0]["key"], json!("binance"));
    assert_eq!(venues[1]["key"], json!("nasdaq"));

    let bd = &b["breakdown"];
    for dim in ["by_asset_class", "by_venue", "by_market_type"] {
        let rows = bd[dim].as_array().unwrap();
        let sum: f64 = rows.iter().map(|r| f64_at(r, "net_pnl")).sum();
        assert!(close(sum, 155.0), "{dim} net sum was {sum}");
    }
    let crypto = &bd["by_asset_class"][0];
    assert_eq!(crypto["trades"], json!(3));
    assert_eq!(crypto["wins"], json!(2));
    assert_eq!(crypto["losses"], json!(1));
}

#[test]
fn daily_pnl_sums_to_the_pooled_equity_change() {
    let b = bundle();
    // Pooled equity 15000 -> 15125 -> 15180; each difference lands in the
    // later bar's day bucket (2026-06-02 and 2026-06-03).
    let daily = b["breakdown"]["daily_pnl"].as_array().unwrap();
    assert_eq!(daily.len(), 2);
    assert_eq!(daily[0]["key"], json!("2026-06-02"));
    assert!(close(f64_at(&daily[0], "pnl"), 125.0));
    assert_eq!(daily[1]["key"], json!("2026-06-03"));
    assert!(close(f64_at(&daily[1], "pnl"), 55.0));
    let total: f64 = daily.iter().map(|r| f64_at(r, "pnl")).sum();
    assert!(close(total, 180.0)); // 15180 - 15000.

    let monthly = b["breakdown"]["monthly_pnl"].as_array().unwrap();
    assert_eq!(monthly.len(), 1);
    assert_eq!(monthly[0]["key"], json!("2026-06"));
    assert!(close(f64_at(&monthly[0], "pnl"), 180.0));

    let yearly = b["breakdown"]["yearly_pnl"].as_array().unwrap();
    assert_eq!(yearly.len(), 1);
    assert_eq!(yearly[0]["key"], json!("2026"));
    assert!(close(f64_at(&yearly[0], "pnl"), 180.0));
}

#[test]
fn tag_stats_reconcile_to_the_trade_list() {
    let b = bundle();
    let by_reason = b["tags"]["by_exit_reason"].as_array().unwrap();
    // Sorted by tag: "" < "margin_call" < "signal".
    assert_eq!(by_reason.len(), 3);
    assert_eq!(by_reason[0]["tag"], json!(""));
    assert_eq!(by_reason[0]["count"], json!(1));
    assert_eq!(by_reason[1]["tag"], json!("margin_call"));
    assert!(close(f64_at(&by_reason[1], "total_pnl"), -50.0));
    assert_eq!(by_reason[2]["tag"], json!("signal"));
    assert_eq!(by_reason[2]["count"], json!(2));
    assert!(close(f64_at(&by_reason[2], "total_pnl"), 175.0));

    let count_sum: usize = by_reason
        .iter()
        .map(|t| t["count"].as_u64().unwrap() as usize)
        .sum();
    assert_eq!(count_sum, 4);
    let pnl_sum: f64 = by_reason.iter().map(|t| f64_at(t, "total_pnl")).sum();
    assert!(close(pnl_sum, 155.0));

    let by_dir = b["tags"]["by_direction"].as_array().unwrap();
    assert_eq!(by_dir.len(), 2);
    assert_eq!(by_dir[0]["tag"], json!("long"));
    assert_eq!(by_dir[0]["count"], json!(3));
    assert!(close(f64_at(&by_dir[0], "total_pnl"), 125.0));
    assert_eq!(by_dir[1]["tag"], json!("short"));
    assert!(close(f64_at(&by_dir[1], "total_pnl"), 30.0));
}

#[test]
fn exposure_and_open_trades_match_hand_computed_intervals() {
    let b = bundle();
    let per = b["exposure"]["per_instrument"].as_array().unwrap();
    assert_eq!(per.len(), 2);
    // A: two full days plus the open trade running to the window end.
    let open_run = TO_MS - (DAY2_MS + TEN_AM_MS);
    let a_time = per[0]["time_in_market_ms"].as_i64().unwrap();
    assert_eq!(a_time, 2 * DAY_MS + open_run);
    let window = (TO_MS - DAY0_MS) as f64;
    assert!(close(
        f64_at(&per[0], "time_in_market_frac"),
        a_time as f64 / window
    ));
    // B: one two-day trade.
    assert_eq!(per[1]["time_in_market_ms"].as_i64().unwrap(), 2 * DAY_MS);

    // A1+A2 span day0+10h -> day2+10h with B1 underneath; A3 runs to the end.
    let conc = &b["exposure"]["concurrent"];
    assert_eq!(conc["max_concurrent"], json!(2));
    assert_eq!(
        conc["time_with_any_position_ms"].as_i64().unwrap(),
        2 * DAY_MS + open_run
    );

    let open = b["open_trades"].as_array().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["instrument_id"], json!(A));
    assert_eq!(open[0]["direction"], json!("short"));
    assert_eq!(
        open[0]["entry_time_ms"].as_i64().unwrap(),
        DAY2_MS + TEN_AM_MS
    );
    assert!(close(f64_at(&open[0], "pnl"), 30.0));
}

#[test]
fn correlation_matrix_is_symmetric_with_unit_diagonal() {
    let b = bundle();
    let corr = &b["correlation"];
    assert_eq!(corr["labels"], json!([A, B]));
    let m = corr["matrix"].as_array().unwrap();
    assert_eq!(m.len(), 2);
    assert!(close(m[0][0].as_f64().unwrap(), 1.0));
    assert!(close(m[1][1].as_f64().unwrap(), 1.0));
    let off = m[0][1].as_f64().unwrap();
    assert!(close(m[1][0].as_f64().unwrap(), off));
    assert!((-1.0..=1.0).contains(&off));
    // One pair: the average pairwise correlation is that entry.
    let avg = f64_at(corr, "average_pairwise");
    assert!(close(avg, off));
    let div = f64_at(corr, "diversification_score");
    assert!(close(div, (1.0 - avg).clamp(0.0, 1.0)));
}

#[test]
fn drawdown_reports_pooled_and_per_instrument_depth() {
    let b = bundle();
    let dd = &b["drawdown"];
    // Pooled equity 15000 -> 15125 -> 15180 never declines.
    assert!(f64_at(dd, "pooled_max_drawdown").abs() < 1e-12);
    assert_eq!(dd["pooled_episodes"], json!([]));
    let per = dd["per_instrument_max_drawdown"].as_array().unwrap();
    assert_eq!(per.len(), 2);
    // A declines once: 10080/10100 - 1. B never declines.
    assert!(close(
        f64_at(&per[0], "max_drawdown"),
        10080.0 / 10100.0 - 1.0
    ));
    assert!(f64_at(&per[1], "max_drawdown").abs() < 1e-12);
}

#[test]
fn malformed_requests_answer_with_an_error_object() {
    let out = joseph_backtest_multi::bundle::multi_bundle_json(r#"{"instruments": []}"#);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert!(
        v.get("error").is_some(),
        "expected an error object, got {v}"
    );
}

#[test]
fn pooled_equity_section_carries_the_sampled_curve() {
    let b = bundle();
    let pe = &b["pooled_equity"];
    assert_eq!(pe["truncated"], json!(false));
    let points = pe["points"].as_array().unwrap();
    // Pooled equity is 15000 -> 15125 -> 15180 across the three window bars.
    assert_eq!(points.len(), 3);
    assert_eq!(points[0], json!([DAY0_MS, 15000.0]));
    assert_eq!(points[1], json!([DAY1_MS, 15125.0]));
    assert_eq!(points[2], json!([DAY2_MS, 15180.0]));
}
