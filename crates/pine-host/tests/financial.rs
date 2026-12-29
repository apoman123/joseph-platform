// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! `request.financial` through the shared host: declaration emits the
//! financial fetch, and a run steps the prefetched points by bar time
//! without look-ahead.

use joseph_pine_host::{CompileRequest, RunRequest, compile, run};
use serde_json::{Value, json};

/// A Nasdaq contract instrument.
fn instrument() -> Value {
    json!({
        "instrument_id": "nasdaq:stock:AAPL",
        "key": {"venue": "nasdaq", "market_type": "stock", "venue_market_id": "AAPL",
                "canonical_base": "AAPL", "quote": "USD", "settlement": "USD"},
        "display_symbol": "AAPL", "tick_size": "0.01", "lot_size": "1",
        "contract_multiplier": "1", "asset_class": "EQUITY", "calendar": "XNYS",
    })
}

/// Daily bar records from a fixed start, oldest first.
fn bars(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            let time = 1_700_000_000_000_i64 + i as i64 * 86_400_000;
            json!({
                "time_ms": time, "end_ms": time + 86_400_000, "is_final": true,
                "open": 100.0, "high": 101.0, "low": 99.0, "close": 100.5,
                "volume": 1000.0,
            })
        })
        .collect()
}

const SOURCE: &str = r#"//@version=6
indicator("Financial")
plot(request.financial(syminfo.tickerid, "TOTAL_REVENUE", "FQ"), "Revenue")
"#;

/// The declaration names the financial fetch with its resolved instrument.
#[test]
fn declaration_emits_financial_fetch() {
    let request = CompileRequest {
        source: SOURCE.to_owned(),
        script_id: "financial".to_owned(),
        kind: Some("indicator".to_owned()),
        libraries: Default::default(),
        instrument: Some(instrument()),
    };
    let report = compile(&request);
    assert_eq!(report["valid"], json!(true), "{report}");
    let fetches = report["declaration"]["financial_requests"]
        .as_array()
        .expect("financial_requests");
    assert_eq!(fetches.len(), 1);
    assert_eq!(fetches[0]["symbol"], json!("nasdaq:stock:AAPL"));
    assert_eq!(fetches[0]["financial_id"], json!("TOTAL_REVENUE"));
    assert_eq!(fetches[0]["period"], json!("FQ"));
    assert_eq!(fetches[0]["instrument_id"], json!("nasdaq:stock:AAPL"));
    // A bad id is a compile diagnostic, not a declaration.
    let bad = CompileRequest {
        source: SOURCE.replacen("TOTAL_REVENUE", "NO_SUCH_ID", 1),
        ..request
    };
    let report = compile(&bad);
    assert_eq!(report["valid"], json!(false), "{report}");
}

/// A run steps prefetched points by publication time: na before the
/// first point, then the last published value.
#[test]
fn run_steps_prefetched_financial_points() {
    let mut request: RunRequest = serde_json::from_value(json!({
        "source": SOURCE, "script_id": "financial", "kind": "indicator",
        "instrument": instrument(), "timeframe": "1d", "bars": bars(10),
        "financials": [{
            "symbol": "nasdaq:stock:AAPL", "financial_id": "TOTAL_REVENUE",
            "period": "FQ",
            "points": [[1_700_000_000_000_i64 + 3 * 86_400_000, 100.0],
                       [1_700_000_000_000_i64 + 7 * 86_400_000, 200.0]],
        }],
    }))
    .expect("bundle");
    request.financials[0].points[0].0 = 1_700_000_000_000 + 3 * 86_400_000;
    let outcome = run(&request);
    assert!(outcome["error"].is_null(), "{outcome}");
    let points = outcome["result"]["plots"][0]["points"]
        .as_array()
        .expect("points");
    let values: Vec<Option<f64>> = points.iter().map(|point| point["value"].as_f64()).collect();
    assert_eq!(values[..3], [None, None, None]);
    assert_eq!(
        values[3..7],
        [Some(100.0), Some(100.0), Some(100.0), Some(100.0)]
    );
    assert_eq!(values[7..], [Some(200.0), Some(200.0), Some(200.0)]);
}
