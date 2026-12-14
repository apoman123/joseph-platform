// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Host-side verification of Python and Rust SDK strategy runs, the
//! counterpart of the Python service's `scripts/accounting.py`.
//!
//! A strategy runs on `joseph-backtest`'s broker emulator wherever its code
//! runs (a Python worker or sandbox, a Wasm guest) and reports a broker
//! record: its declared properties, the tape of its orders, the fills it
//! saw and its entries' protective levels. The host never trusts that
//! record: [`reconcile`] replays the tape over the source bars with the
//! settings the host resolved, refuses fills that do not reproduce, and
//! returns its own fills, trades, waiting orders, equity, metrics and
//! Strategy Report. Both services call the same `joseph_backtest`
//! function, so they answer alike.

use super::models::{ScriptResult, ScriptRun};
use crate::api::error::V1Error;
use joseph_backtest::{
    Backtest, Bar, BenchmarkContext, HostRun, InputValue, ReportContext, RunRequest, RunSettings,
    verify_run,
};
use serde_json::{Map, Value};

/// Returns the broker settings of a strategy run of `request` on the
/// contract `Instrument` `instrument`, as both the script and the host use
/// them.
pub fn run_settings(instrument: &Value, request: &ScriptRun) -> RunSettings {
    RunSettings::from_request(&RunRequest {
        instrument: instrument.clone(),
        strategy_properties: request.strategy_properties.clone(),
        initial_equity: Some(request.initial_equity),
        commission_bps: Some(request.commission_bps),
        slippage_bps: Some(request.slippage_bps),
        currency_rates: request.currency_rates.clone(),
    })
}

/// Returns the Properties tab's inputs: every input by name, in name order,
/// text values as they are and others as compact JSON.
fn input_values(inputs: &Map<String, Value>) -> Vec<InputValue> {
    let mut values: Vec<InputValue> = inputs
        .iter()
        .map(|(name, value)| InputValue {
            name: name.clone(),
            value: match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            },
        })
        .collect();
    values.sort_by(|a, b| a.name.cmp(&b.name));
    values
}

/// Returns the source bar `bar` (a bar record) for the broker.
fn bar_of(bar: &Value) -> Bar {
    let field = |name: &str| bar[name].as_f64().unwrap_or(f64::NAN);
    Bar::new(
        bar["time_ms"].as_i64().unwrap_or_default(),
        field("open"),
        field("high"),
        field("low"),
        field("close"),
        bar["volume"].as_f64().unwrap_or_default(),
    )
}

/// Returns the bundle's `intrabars` (the bar magnifier's lower-timeframe
/// bars per chart bar) as the broker's bars; empty when the run fetched
/// none.
fn intrabar_bars(intrabars: Option<&Value>) -> Vec<Vec<Bar>> {
    intrabars
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|row| row.as_array().into_iter().flatten().map(bar_of).collect())
        .collect()
}

/// Verifies the broker `record` of a strategy `result` over the
/// authoritative `bars` with the run's `settings`, and returns the result
/// with the host's fills, trades, orders, position, equity, metrics and
/// Strategy Report; `inputs` fill the report's Properties tab,
/// `intrabars` (the bundle's bar-magnifier feed) replay the fills along,
/// and `benchmark` (the benchmark symbol the run names, its closes
/// aligned with the bars) fills the report's benchmark analytics.
///
/// # Errors
///
/// Returns a validation error when the record is missing, malformed, out
/// of bounds or does not reproduce its fills, or when a property is
/// refused.
#[allow(clippy::too_many_arguments)]
pub fn reconcile(
    mut result: ScriptResult,
    record: Option<Value>,
    bars: &[Value],
    request: &ScriptRun,
    settings: &RunSettings,
    inputs: &Map<String, Value>,
    intrabars: Option<&Value>,
    benchmark: Option<&BenchmarkContext>,
) -> Result<ScriptResult, V1Error> {
    if result.kind != "strategy" {
        return Ok(result);
    }
    let Some(record) = record.filter(|record| !record.is_null()) else {
        return Err(V1Error::validation(
            "the strategy did not report its orders; rebuild the script runner image",
        ));
    };
    let record: Backtest = serde_json::from_value(record).map_err(|error| {
        V1Error::validation(format!("the strategy record is malformed: {error}"))
    })?;
    let run = HostRun {
        settings: settings.clone(),
        bars: bars.iter().map(bar_of).collect(),
        timeframe: request.tf.clone(),
        record,
        context: ReportContext {
            symbol: Some(request.instrument_id.clone()),
            timeframe: Some(request.tf.clone()),
            inputs: input_values(inputs),
            benchmark: benchmark.cloned(),
        },
        intrabars: intrabar_bars(intrabars),
    };
    let verified = verify_run(&run).map_err(|error| V1Error::validation(error.to_string()))?;
    let summary = serde_json::to_value(&verified.summary).map_err(|_| contract())?;
    let fields = |name: &str| summary[name].clone();
    result.fills = serde_json::from_value(fields("fills")).map_err(|_| contract())?;
    result.trades = serde_json::from_value(fields("trades")).map_err(|_| contract())?;
    result.orders = serde_json::from_value(fields("orders")).map_err(|_| contract())?;
    result.equity_curve = serde_json::from_value(fields("equity_curve")).map_err(|_| contract())?;
    result.metrics = verified.summary.metrics.clone();
    result.position_size = verified.summary.position_size;
    result.strategy = Some(serde_json::to_value(&verified.report).map_err(|_| contract())?);
    if !result.check() {
        return Err(contract());
    }
    Ok(result)
}

/// The error of a verified run that does not fit the result contract.
fn contract() -> V1Error {
    V1Error::validation("script output does not match the plot/simulation contract")
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_backtest::{
        Command, Direction, EntryArgs, ExitArgs, Stage, Step, Tape, bar_inputs, script_props,
    };
    use serde_json::json;

    /// Returns hourly source bars as bar records.
    fn bars() -> Vec<Value> {
        (0..12)
            .map(|i| {
                let price = 100.0 + f64::from(i % 5) * 2.0 - f64::from(i / 5);
                json!({"time_ms": i64::from(i) * 3_600_000, "open": price,
                    "high": price + 3.0, "low": price - 3.0, "close": price + 1.0,
                    "volume": 10.0, "is_final": true})
            })
            .collect()
    }

    /// Returns a strategy run request on the test bars.
    fn request() -> ScriptRun {
        serde_json::from_value(json!({"instrument_id": "mock:perp:BTCUSD", "tf": "1h"}))
            .expect("a run")
    }

    /// Returns an empty strategy result as a guest returns it.
    fn result() -> ScriptResult {
        serde_json::from_value(json!({
            "script_id": "s", "version": 1, "kind": "strategy", "source_hash": "h",
            "instrument_id": "mock:perp:BTCUSD", "tf": "1h", "bars_count": 12,
            "feed_state": "LIVE", "data_source": "x", "complete": true, "overlay": true,
            "plots": [], "fills": [], "equity_curve": [], "metrics": {},
        }))
        .expect("a result")
    }

    /// Returns the honest record of a strategy that enters on bar 1 with a
    /// bracket and enters short on bar 8, run as an SDK runs it.
    fn honest(settings: &RunSettings) -> Value {
        let tape = Tape {
            steps: vec![
                Step {
                    bar: 1,
                    stage: Stage::Close,
                    commands: vec![
                        Command::Entry(EntryArgs::new("long", Direction::Long).qty(2.0)),
                        Command::Exit(ExitArgs::new("X", "long").profit(400.0).loss(300.0)),
                    ],
                },
                Step {
                    bar: 11,
                    stage: Stage::Close,
                    commands: vec![Command::Entry(
                        EntryArgs::new("short", Direction::Short).qty(1.0),
                    )],
                },
            ],
        };
        let bars: Vec<Bar> = bars().iter().map(bar_of).collect();
        let props = script_props(&Map::new(), settings, bars[0].open).expect("props");
        let ran = joseph_backtest::replay(props, &bar_inputs(&bars, "1h"), &tape);
        json!({
            "declared": {}, "tape": tape, "fills": ran.broker.fills,
            "protections": [{"bar": 11, "id": "short", "stop": 120.0}],
        })
    }

    /// Returns the settings of `request` on an instrument with a 0.01 tick.
    fn settings(request: &ScriptRun) -> RunSettings {
        run_settings(&json!({"tick_size": "0.01"}), request)
    }

    /// An honest record verifies and the host's fields replace the guest's.
    #[test]
    fn honest_records_verify() {
        let request = request();
        let settings = settings(&request);
        let inputs = Map::from_iter([("fast".to_owned(), json!(5))]);
        let verified = reconcile(
            result(),
            Some(honest(&settings)),
            &bars(),
            &request,
            &settings,
            &inputs,
            None,
            None,
        )
        .expect("verifies");
        assert_eq!(verified.fills.len(), 2, "{:?}", verified.fills);
        assert_eq!(verified.trades.len(), 1);
        assert_eq!(verified.equity_curve.len(), 12);
        assert_eq!(verified.metrics["initial_equity"], 10_000.0);
        let orders = &verified.orders;
        assert_eq!(orders.len(), 1);
        assert_eq!(
            (orders[0].action.as_str(), orders[0].stop),
            ("short", Some(120.0))
        );
        let report = verified.strategy.expect("a Strategy Report");
        assert_eq!(report["report"]["properties"]["inputs"][0]["value"], "5");
        assert_eq!(report["report"]["properties"]["symbol"], "mock:perp:BTCUSD");
    }

    /// Forged, malformed and refused records are validation errors.
    #[test]
    fn forged_or_malformed_records_are_refused() {
        let request = request();
        let settings = settings(&request);
        let check = |record: Option<Value>, settings: &RunSettings, needle: &str| {
            let error = reconcile(
                result(),
                record,
                &bars(),
                &request,
                settings,
                &Map::new(),
                None,
                None,
            )
            .expect_err("refused");
            assert_eq!(error.status().as_u16(), 422, "{needle}");
            assert!(error.message().contains(needle), "{}", error.message());
        };
        check(None, &settings, "did not report its orders");
        check(Some(json!({"tape": 3})), &settings, "malformed");
        let mut forged = honest(&settings);
        forged["fills"][0]["price"] = json!(1.0);
        check(Some(forged), &settings, "do not reconcile");
        let mut missing = honest(&settings);
        missing["fills"].as_array_mut().unwrap().pop();
        check(Some(missing), &settings, "do not reconcile");
        let mut extra = honest(&settings);
        let first = extra["fills"][0].clone();
        extra["fills"].as_array_mut().unwrap().push(first);
        check(Some(extra), &settings, "do not reconcile");
        let mut late = honest(&settings);
        late["tape"]["steps"][1]["bar"] = json!(12);
        check(Some(late), &settings, "do not follow the run's bars");
        let mut fill_stage = honest(&settings);
        fill_stage["tape"]["steps"][0]["stage"] = json!({"fill": 0});
        check(Some(fill_stage), &settings, "bar's close only");
        let mut bad_id = honest(&settings);
        bad_id["tape"]["steps"][0]["commands"][0]["entry"]["id"] = json!("");
        check(Some(bad_id), &settings, "must not be empty");
        let mut unknown = honest(&settings);
        unknown["declared"] = json!({"title": "x"});
        check(Some(unknown), &settings, "unknown strategy property");
    }

    /// Other roles pass through untouched.
    #[test]
    fn other_roles_pass_through() {
        let mut indicator = result();
        indicator.kind = "indicator".into();
        let request = request();
        let same = reconcile(
            indicator.clone(),
            None,
            &bars(),
            &request,
            &settings(&request),
            &Map::new(),
            None,
            None,
        )
        .expect("passes");
        assert_eq!(same, indicator);
    }

    /// A run that names a benchmark gets its analytics in the report.
    #[test]
    fn a_named_benchmark_reaches_the_report() {
        let request = request();
        let settings = settings(&request);
        // A benchmark that moves, one close per bar of the run.
        let closes: Vec<f64> = (0..12).map(|i| 100.0 + f64::from(i % 4) * 2.0).collect();
        let benchmark = BenchmarkContext {
            instrument: "mock:perp:ETHUSD".into(),
            closes,
        };
        let verified = reconcile(
            result(),
            Some(honest(&settings)),
            &bars(),
            &request,
            &settings,
            &Map::new(),
            None,
            Some(&benchmark),
        )
        .expect("verifies");
        let report = verified.strategy.expect("a Strategy Report");
        let bench = &report["report"]["benchmark"];
        assert_eq!(bench["instrument"], "mock:perp:ETHUSD");
        assert_eq!(bench["equity"].as_array().map(Vec::len), Some(12));
        assert!(
            bench["beta"].is_f64(),
            "the moving benchmark has a beta: {bench}"
        );
    }
}
