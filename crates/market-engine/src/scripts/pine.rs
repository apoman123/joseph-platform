// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pine Script versions: a port of the Python service's
//! `scripts/pine.py` and the Pine half of `scripts/service.py`.
//!
//! Both services call the same Rust host (`joseph-pine-host`): this service
//! directly, the Python service through the `joseph_pine` extension. The
//! service loads what a run needs (library versions, other series and
//! their instruments) and the host compiles and runs, so a Pine script
//! gives the same result in either service.
//!
//! Pine has no I/O and the engine is memory-safe Rust: a script cannot
//! open files, sockets or processes, and the engine bounds loop iterations
//! and time per bar, history, drawings and collections. A run therefore
//! needs no Docker sandbox; it runs on a blocking thread under a
//! wall-clock timeout the engine checks before every bar.

use super::{Resolved, ScriptsHost, Source, bar_record, history, instrument_body, tenant};
use crate::api::{V1, error::V1Error};
use joseph_contracts::{Instrument, Timeframe};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Wall-clock limit of one Pine run, in milliseconds (Python
/// `pine.TIMEOUT_S`).
pub const TIMEOUT_MS: u64 = 10_000;
/// Most library versions one resolved import graph holds.
const GRAPH_NODES: usize = 64;
/// Most source bytes one resolved import graph holds.
const GRAPH_BYTES: usize = 1_000_000;
/// Deepest library import chain.
const GRAPH_DEPTH: usize = 16;

/// Returns whether a stored script body is a Pine version.
pub fn is_pine_body(body: &Value) -> bool {
    body["language"] == "pine"
}

/// Returns whether a resolved script is a Pine version.
pub fn is_pine(script: &Resolved<'_>) -> bool {
    matches!(&script.source, Source::Tenant(version) if is_pine_body(&version.body))
}

/// Returns the version of an import path, or 0.
fn library_version(path: &str) -> i64 {
    path.rsplit('/')
        .next()
        .and_then(|version| version.parse().ok())
        .unwrap_or(0)
}

/// Resolves the libraries a Pine version imports, transitively (Python
/// `ScriptService.pine_libraries`): a pin keyed by the import path, else
/// the tenant's Pine library named by the path at its version; a path that
/// resolves to no saved library is left for the compiler to report.
///
/// # Errors
///
/// 422 when the graph exceeds its budget or a path names a script that is
/// not a Pine library.
pub async fn libraries(
    host: &ScriptsHost,
    tenant_id: &str,
    script: &Value,
) -> Result<BTreeMap<String, String>, V1Error> {
    let mut sources: BTreeMap<String, String> = BTreeMap::new();
    let mut pending: Vec<(Value, usize)> = vec![(script.clone(), 0)];
    let mut size = 0;
    while let Some((importer, depth)) = pending.pop() {
        let source = importer["source"].as_str().unwrap_or_default();
        for path in joseph_pine_host::imports(source) {
            if sources.contains_key(&path) {
                continue;
            }
            let pinned = &importer["libraries"][&path];
            let (script_id, version) = if pinned.is_object() {
                (
                    pinned["script_id"].as_str().unwrap_or_default().to_owned(),
                    pinned["version"].as_i64().unwrap_or_default(),
                )
            } else {
                match joseph_pine_host::library_script_id(&path) {
                    Some(slug) => (slug, library_version(&path)),
                    None => continue,
                }
            };
            if depth + 1 > GRAPH_DEPTH {
                return Err(V1Error::validation("library import depth exceeds sixteen"));
            }
            let library = match tenant::get(host, tenant_id, &script_id, Some(version)).await {
                Ok(library) => library,
                Err(err) if err.code() == "NOT_FOUND" => continue,
                Err(err) => return Err(err),
            };
            if library.text_field("kind") != "library" || !is_pine_body(&library.body) {
                return Err(V1Error::validation(format!(
                    "{path} names {script_id} version {version}, which is not a Pine library"
                )));
            }
            let text = library.text_field("source").to_owned();
            size += text.len();
            sources.insert(path, text);
            if sources.len() >= GRAPH_NODES || size > GRAPH_BYTES {
                return Err(V1Error::validation(
                    "resolved library graph exceeds its source budget",
                ));
            }
            pending.push((library.body, depth + 1));
        }
    }
    Ok(sources)
}

/// Keeps the valid diagnostics of an engine reply.
fn diagnostics(raw: &Value) -> Vec<Value> {
    super::models::diagnostics_of(raw)
}

/// Returns the first 1000 characters of `text`.
fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Compiles a Pine version and returns its declaration (Python
/// `pine.declaration_of`).
///
/// # Errors
///
/// A script error with line and column diagnostics when the source does
/// not compile or declares another role.
pub async fn declaration(
    host: &ScriptsHost,
    tenant_id: &str,
    script: &Value,
) -> Result<Value, V1Error> {
    let libraries = libraries(host, tenant_id, script).await?;
    compile(script, libraries, None).await
}

/// Compiles a Pine version without an instrument and returns the engine's
/// whole report (Python `pine.compile_source`): `valid`, `message`,
/// `diagnostics`, `declaration`, `series_plots` and `screener_plots`.
///
/// # Errors
///
/// 422 when the version's library graph cannot be resolved.
pub async fn report(host: &ScriptsHost, tenant_id: &str, script: &Value) -> Result<Value, V1Error> {
    let request = joseph_pine_host::CompileRequest {
        source: script["source"].as_str().unwrap_or_default().to_owned(),
        script_id: script["script_id"].as_str().unwrap_or_default().to_owned(),
        kind: script["kind"].as_str().map(str::to_owned),
        libraries: libraries(host, tenant_id, script).await?,
        instrument: None,
    };
    tokio::task::spawn_blocking(move || joseph_pine_host::compile(&request))
        .await
        .map_err(|_| V1Error::validation("RuntimeError: the Pine compiler stopped"))
}

/// Compiles a Pine version with `libraries`, for `instrument` when given,
/// and returns its declaration.
async fn compile(
    script: &Value,
    libraries: BTreeMap<String, String>,
    instrument: Option<Value>,
) -> Result<Value, V1Error> {
    let request = joseph_pine_host::CompileRequest {
        source: script["source"].as_str().unwrap_or_default().to_owned(),
        script_id: script["script_id"].as_str().unwrap_or_default().to_owned(),
        kind: script["kind"].as_str().map(str::to_owned),
        libraries,
        instrument,
    };
    let report = tokio::task::spawn_blocking(move || joseph_pine_host::compile(&request))
        .await
        .map_err(|_| V1Error::validation("RuntimeError: the Pine compiler stopped"))?;
    if report["valid"] != true {
        let message = report["message"].as_str().unwrap_or("invalid Pine source");
        return Err(V1Error::script(
            clip(message, 1000),
            diagnostics(&report["diagnostics"]),
            Value::Null,
        ));
    }
    // The compiler's warnings travel with the declaration for validation
    // responses; saving ignores them.
    let mut declaration = report["declaration"].clone();
    declaration["diagnostics"] = Value::Array(diagnostics(&report["diagnostics"]));
    Ok(declaration)
}

/// Returns the error of a failed run (Python `pine.failure`).
fn failure(outcome: &Value) -> V1Error {
    let error = &outcome["error"];
    V1Error::script(
        clip(
            error["message"].as_str().unwrap_or("the Pine run failed"),
            1000,
        ),
        diagnostics(&error["diagnostics"]),
        super::models::console_of(&error["console"]),
    )
}

/// Runs a bundle on a blocking thread.
async fn run(mut bundle: Value) -> Result<Value, V1Error> {
    bundle["timeout_ms"] = json!(TIMEOUT_MS);
    let request: joseph_pine_host::RunRequest = serde_json::from_value(bundle)
        .map_err(|err| V1Error::validation(format!("malformed Pine run: {err}")))?;
    tokio::task::spawn_blocking(move || joseph_pine_host::run(&request))
        .await
        .map_err(|_| V1Error::validation("RuntimeError: the Pine engine stopped unexpectedly"))
}

/// Loads one series a Pine script reads (Python `_pine_series`): closed
/// bars up to the chart's last bar and the instrument, or None when Joseph
/// cannot serve it.
async fn series(v1: &V1, fetch: &Value, bars: &[Value]) -> Option<(Value, Value)> {
    let instrument_id = fetch["instrument_id"].as_str()?;
    let tf: Timeframe = serde_json::from_value(fetch["tf"].clone()).ok()?;
    let instrument: Instrument = instrument_id.parse().ok()?;
    let body = instrument_body(v1, &instrument).await.ok()?;
    let to_ms = bars.last()?["end_ms"].as_u64();
    let batch = history(v1, instrument_id, tf, None, to_ms, 5_000)
        .await
        .ok()?;
    let records: Vec<Value> = batch
        .candles
        .iter()
        .filter(|bar| bar.is_final)
        .map(bar_record)
        .collect();
    Some((
        json!({"symbol": fetch["symbol"], "timeframe": fetch["timeframe"], "bars": records}),
        body,
    ))
}

/// Adds the series `fetches` describe to `bundle` (Python
/// `_load_pine_series`).
async fn load_series(v1: &V1, bundle: &mut Value, fetches: &[Value]) {
    let mut loaded: Vec<(Value, Value)> = bundle["series"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| (row["symbol"].clone(), row["timeframe"].clone()))
        .collect();
    for fetch in fetches {
        let key = (fetch["symbol"].clone(), fetch["timeframe"].clone());
        if loaded.contains(&key) {
            continue;
        }
        loaded.push(key);
        let bars = bundle["bars"].as_array().cloned().unwrap_or_default();
        let Some((found, instrument)) = series(v1, fetch, &bars).await else {
            continue;
        };
        if let Some(rows) = bundle["series"].as_array_mut() {
            rows.push(found);
        }
        if let (Some(symbols), Some(symbol)) =
            (bundle["symbols"].as_object_mut(), fetch["symbol"].as_str())
        {
            symbols.insert(symbol.to_owned(), instrument);
        }
    }
}

/// Loads `request.financial` period histories into `bundle` (Python
/// `_load_pine_financials`): one fundamentals fetch per (instrument, id,
/// period), skipped when the board cannot serve it, so the run reads
/// `na` instead of failing.
async fn load_financials(v1: &V1, bundle: &mut Value, fetches: &[Value]) {
    let Some(service) = &v1.fundamentals else {
        return;
    };
    let mut loaded: Vec<(String, String, String)> = bundle["financials"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some((
                row["symbol"].as_str()?.to_owned(),
                row["financial_id"].as_str()?.to_owned(),
                row["period"].as_str()?.to_owned(),
            ))
        })
        .collect();
    for fetch in fetches {
        let (Some(symbol), Some(financial_id), Some(period), Some(instrument_id)) = (
            fetch["symbol"].as_str(),
            fetch["financial_id"].as_str(),
            fetch["period"].as_str(),
            fetch["instrument_id"].as_str(),
        ) else {
            continue;
        };
        if loaded.contains(&(
            symbol.to_owned(),
            financial_id.to_owned(),
            period.to_owned(),
        )) {
            continue;
        }
        loaded.push((
            symbol.to_owned(),
            financial_id.to_owned(),
            period.to_owned(),
        ));
        let Ok(instrument): Result<Instrument, _> = instrument_id.parse() else {
            continue;
        };
        let now_ms = v1.clock.now_ms();
        let results = service
            .statement_history(
                std::slice::from_ref(&instrument),
                financial_id,
                period,
                now_ms,
            )
            .await;
        if let Some(Ok(points)) = results.get(&instrument) {
            if let Some(rows) = bundle["financials"].as_array_mut() {
                rows.push(json!({
                    "symbol": symbol,
                    "financial_id": financial_id,
                    "period": period,
                    "points": points,
                }));
            }
        }
    }
}

/// Runs a Pine version (Python `_execute_pine`): the series its
/// declaration reads are loaded first, and series it asked for at run time
/// for one more pass. A scan bundle (`symbols`) runs once per symbol.
///
/// # Errors
///
/// A script error when the script fails to compile or run.
pub async fn execute(
    host: &ScriptsHost,
    v1: &V1,
    tenant_id: &str,
    script: &Resolved<'_>,
    data: Value,
) -> Result<Value, V1Error> {
    let Source::Tenant(version) = &script.source else {
        return Err(V1Error::not_found("script source is unavailable"));
    };
    let body = &version.body;
    let libraries = libraries(host, tenant_id, body).await?;
    if let Some(rows) = data["symbols"].as_array() {
        let mut results = Vec::with_capacity(rows.len());
        for row in rows {
            let instrument_id = row["instrument_id"].clone();
            if row["bars"].as_array().is_none_or(Vec::is_empty) {
                results.push(json!({"instrument_id": instrument_id, "matched": false,
                                    "error": "Pine filters need history bars",
                                    "unavailable": true}));
                continue;
            }
            let single = json!({
                "kind": script.kind, "inputs": data.get("inputs").cloned().unwrap_or(json!({})),
                "timeframe": data["timeframe"], "bars": row["bars"],
                "instrument": row["instrument"],
            });
            match Box::pin(execute(host, v1, tenant_id, script, single)).await {
                Ok(result) => results.push(json!({"instrument_id": instrument_id,
                    "matched": result["matched"] == true, "error": Value::Null})),
                Err(err) => results.push(json!({"instrument_id": instrument_id, "matched": false,
                    "error": clip(err.message(), 300)})),
            }
        }
        return Ok(json!({"results": results}));
    }
    let mut bundle = json!({
        "source": body["source"], "script_id": body["script_id"], "kind": script.kind,
        "libraries": libraries, "instrument": data["instrument"],
        "timeframe": data["timeframe"], "bars": data["bars"],
        "inputs": data.get("inputs").cloned().unwrap_or_else(|| Value::Object(Map::new())),
        "series": [], "symbols": {},
    });
    if let Some(properties) = data.get("strategy_properties") {
        bundle["strategy_properties"] = properties.clone();
    }
    if let Some(rates) = data.get("currency_rates") {
        bundle["currency_rates"] = rates.clone();
    }
    if let Some(benchmark) = data.get("benchmark") {
        bundle["benchmark"] = benchmark.clone();
    }
    if data["provisional_alerts"] == true {
        bundle["provisional_alerts"] = json!(true);
    }
    // Compiled for this chart, so syminfo.tickerid names its symbol.
    let declaration = compile(
        body,
        serde_json::from_value(bundle["libraries"].clone()).unwrap_or_default(),
        Some(data["instrument"].clone()),
    )
    .await?;
    let declared: Vec<Value> = declaration["requests"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let financial_declared: Vec<Value> = declaration["financial_requests"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !bundle
        .as_object()
        .is_some_and(|object| object.contains_key("financials"))
    {
        bundle["financials"] = json!([]);
    }
    load_financials(v1, &mut bundle, &financial_declared).await;
    load_series(v1, &mut bundle, &declared).await;
    let mut outcome = run(bundle.clone()).await?;
    let wanted = outcome["wanted"].as_array().cloned().unwrap_or_default();
    if outcome["error"].is_null() && !wanted.is_empty() {
        load_series(v1, &mut bundle, &wanted).await;
        outcome = run(bundle).await?;
    }
    if !outcome["error"].is_null() {
        return Err(failure(&outcome));
    }
    Ok(outcome["result"].clone())
}

/// Tests the helpers; the scripts goldens replay the API.
#[cfg(test)]
mod tests {
    use super::*;

    /// Tells Pine bodies apart and reads import path versions.
    #[test]
    fn reads_bodies_and_paths() {
        assert!(is_pine_body(&json!({"language": "pine"})));
        assert!(!is_pine_body(&json!({"source": "x"})));
        assert_eq!(library_version("me/utils/12"), 12);
        assert_eq!(library_version("me/utils/x"), 0);
    }

    /// Turns a failed run into a script error with its diagnostics and
    /// console.
    #[test]
    fn maps_failures_to_script_errors() {
        let error = failure(&json!({"error": {
            "message": "Pine runtime error: boom",
            "diagnostics": [{"severity": "error", "message": "boom", "line": 4,
                             "column": 5, "end_line": null, "end_column": null,
                             "code": "PineRuntimeError"}],
            "console": {"lines": ["[info] bar 0: x"], "truncated": false},
        }}));
        assert_eq!(error.message(), "Pine runtime error: boom");
        let script = error.script_failure().expect("script failure");
        assert_eq!(script.diagnostics[0]["line"], 4);
        assert_eq!(script.console["lines"][0], "[info] bar 0: x");
    }
}
