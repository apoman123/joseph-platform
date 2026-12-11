// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Checks that a Pine strategy run's Strategy Report (`pine.strategy`)
//! matches the Terminal's contract,
//! `joseph-terminal/packages/contracts/schemas/strategy-report.schema.json`
//! (`StrategyReportOutput`), which the Strategy Report panel, the equity
//! chart and the chart's execution marks read.

use joseph_pine_host::{RunRequest, run};
use serde_json::{Value, json};

/// A generic moving-average cross with a bracket exit and reversals, so the
/// report has long and short trades, an open trade and waiting orders.
const STRATEGY: &str = r#"//@version=6
strategy("Average cross", overlay=true, initial_capital=10000, default_qty_type=strategy.percent_of_equity, default_qty_value=10, commission_type=strategy.commission.percent, commission_value=0.05, pyramiding=1)
fast = ta.sma(close, 5)
slow = ta.sma(close, 13)
if ta.crossover(fast, slow)
    strategy.entry("Long", strategy.long)
if ta.crossunder(fast, slow)
    strategy.entry("Short", strategy.short, comment="Go short")
strategy.exit("Bracket", "Long", profit=400, loss=300)
plot(fast)
plot(slow)
"#;

/// Returns a DEMO perpetual's contract instrument.
fn instrument() -> Value {
    json!({
        "instrument_id": "mock:perp:BTCUSD",
        "key": {"venue": "mock", "market_type": "perp", "venue_market_id": "BTCUSD",
                "canonical_base": "BTC", "quote": "USD", "settlement": "USD"},
        "display_symbol": "BTCUSD", "tick_size": "0.5", "lot_size": "0.001",
        "contract_multiplier": "1", "asset_class": "CRYPTO", "calendar": "24x7",
    })
}

/// Returns `n` daily bar records of a deterministic wave spanning several
/// months, so the monthly ratios have values.
fn bars(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            let x = i as f64;
            let base = 100.0 + (x * 0.11).sin() * 8.0 + (x * 0.023).cos() * 4.0;
            let time = 1_700_000_000_000_i64 + i as i64 * 86_400_000;
            json!({
                "time_ms": time, "end_ms": time + 86_400_000, "is_final": true,
                "open": base, "high": base + 1.5, "low": base - 1.25,
                "close": base + 0.5, "volume": 10.0 + x,
            })
        })
        .collect()
}

/// Returns the compiled contract validator of `StrategyReportOutput`.
fn validator() -> jsonschema::Validator {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../joseph-terminal/packages/contracts/schemas/strategy-report.schema.json"
    );
    let text = std::fs::read_to_string(path).expect("the contract schema is readable");
    let mut schema: Value = serde_json::from_str(&text).expect("the schema is JSON");
    schema["$ref"] = json!("#/$defs/StrategyReportOutput");
    jsonschema::draft202012::options()
        .should_validate_formats(false)
        .build(&schema)
        .expect("the contract schema compiles")
}

/// Runs the strategy (with `properties` replacing its declaration when
/// given) and returns its `pine.strategy`.
fn report(properties: Option<Value>) -> Value {
    let mut request: RunRequest = serde_json::from_value(json!({
        "source": STRATEGY, "script_id": "average-cross", "kind": "strategy",
        "instrument": instrument(), "timeframe": "1d", "bars": bars(240),
    }))
    .expect("bundle");
    request.strategy_properties =
        properties.map(|value| serde_json::from_value(value).expect("properties"));
    let outcome = run(&request);
    assert!(outcome["error"].is_null(), "{}", outcome["error"]);
    outcome["result"]["pine"]["strategy"].clone()
}

/// Asserts that `instance` is a valid `StrategyReportOutput`.
fn assert_valid(instance: &Value) {
    let errors: Vec<String> = validator()
        .iter_errors(instance)
        .map(|error| format!("{} at {}", error, error.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

/// Checks the report, its fills and waiting orders against the contract,
/// with both sides traded and every tab filled in.
#[test]
fn strategy_report_matches_the_terminal_contract() {
    let output = report(None);
    assert_valid(&output);
    let report = &output["report"];
    assert!(
        report["long"]["total_trades"].as_u64() > Some(0),
        "{report}"
    );
    assert!(
        report["short"]["total_trades"].as_u64() > Some(0),
        "{report}"
    );
    assert_eq!(report["equity"].as_array().map(Vec::len), Some(240));
    assert!(report["sharpe"].is_number(), "{}", report["sharpe"]);
    assert_eq!(
        report["properties"]["props"]["qty_type"],
        "percent_of_equity"
    );
    let fills = output["fills"].as_array().expect("fills");
    assert!(
        fills
            .iter()
            .any(|fill| fill.get("reversal_close").is_some())
    );
    assert!(fills.iter().any(|fill| fill["comment"] == "Go short"));
}

/// Checks that overridden properties reach the Properties tab and still
/// match the contract, account currency included.
#[test]
fn overridden_properties_match_the_terminal_contract() {
    let output = report(Some(json!({
        "initial_capital": 5000, "default_qty_type": "fixed", "default_qty_value": 2,
        "commission_type": "cash_per_order", "commission_value": 1.5, "slippage": 2,
        "margin_long": 50, "margin_short": 50, "process_orders_on_close": true,
        "currency": "USD",
    })));
    assert_valid(&output);
    let props = &output["report"]["properties"]["props"];
    assert_eq!(props["initial_capital"], 5000.0);
    assert_eq!(props["qty_type"], "fixed");
    assert_eq!(props["commission_type"], "cash_per_order");
    assert_eq!(props["currency"], "USD");
    assert_eq!(output["report"]["initial_capital"], 5000.0);
}
