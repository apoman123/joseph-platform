// SPDX-License-Identifier: AGPL-3.0-only
//! API contract and golden tests: the shared HTTP scenario
//! (`fixtures/api-scenario.json`) is replayed against the Rust service and
//! every response is compared with the Python service's response to the
//! same request (`fixtures/api-goldens.json`, recorded by
//! `tools/execution_api_goldens.py`) and validated against the contract
//! JSON Schemas.
//!
//! Both services run on a manual clock at 1795000000000 with sequential
//! ids (`id-000001`, ...), so timestamps, preview tokens, body hashes and
//! every other field are compared exactly, with these documented
//! normalizations:
//!
//! * ids are compared up to a consistent one-to-one renaming: the core
//!   allocates an order's id before the `intent.created` audit record,
//!   Python after it (both are UUIDv7 in production, where the order of
//!   allocation is invisible). The audit `hash`/`prev_hash` fields cover
//!   those ids, so they are not compared; instead every Rust chain must
//!   verify (`chain_valid`), and `joseph-execution-core`'s
//!   `cross_language` tests pin the hash function to Python's;
//! * decimal strings that differ only in trailing zeros compare equal, and
//!   risk-check `observed` quotients are compared to 20 decimal places
//!   (Python keeps 28 significant digits, `rust_decimal` 28 decimals);
//! * Pydantic's pattern messages are compared by prefix.

mod support;

use std::collections::BTreeMap;

use joseph_execution_engine::step_up::totp;
use serde_json::{Value, json};
use support::{Contracts, SERVICE_TOKEN, TOKEN_A, TOKEN_B, diff, engine, serve};

/// The shared scenario.
const SCENARIO: &str = include_str!("fixtures/api-scenario.json");
/// The Python service's responses to it.
const GOLDENS: &str = include_str!("fixtures/api-goldens.json");

/// Returns the Python harness `intent_body()`.
fn intent_body() -> Value {
    json!({
        "account_id": "acct-paper-tenant-a", "instrument_id": "mock:perp:BTCUSD",
        "side": "buy", "position_effect": "open", "order_type": "market",
        "quantity_base": "0.010", "limit_price": null, "trigger_price": null,
        "trigger_basis": null, "time_in_force": "IOC", "reduce_only": false,
        "margin_mode": "isolated", "leverage": "2", "bracket": null, "mode": "PAPER",
        "source": "MANUAL_TICKET", "strategy_version_id": null, "signal_id": null,
        "expires_at_ms": null, "preview_token": null
    })
}

/// Returns the value at the dotted `path` (step name first) of `results`.
fn lookup(path: &str, results: &BTreeMap<String, Value>) -> Value {
    let mut parts = path.split('.');
    let mut current = results[parts.next().unwrap()].clone();
    for part in parts {
        current = match current {
            Value::Array(items) => items[part.parse::<usize>().unwrap()].clone(),
            other => other[part].clone(),
        };
    }
    current
}

/// Resolves `${...}` references, `$merge` and the fixed values of `value`.
fn resolve(
    value: &Value,
    results: &BTreeMap<String, Value>,
    fixed: &BTreeMap<&str, Value>,
) -> Value {
    match value {
        Value::Object(map) if map.len() == 1 && map.contains_key("$merge") => {
            let mut merged = serde_json::Map::new();
            for part in map["$merge"].as_array().unwrap() {
                if let Value::Object(obj) = resolve(part, results, fixed) {
                    merged.extend(obj);
                }
            }
            Value::Object(merged)
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), resolve(v, results, fixed)))
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| resolve(v, results, fixed)).collect())
        }
        Value::String(text) => {
            if let Some(v) = fixed.get(text.as_str()) {
                return v.clone();
            }
            if text.starts_with("${") && text.ends_with('}') && text.matches("${").count() == 1 {
                return lookup(&text[2..text.len() - 1], results);
            }
            let mut out = text.clone();
            while let Some(start) = out.find("${") {
                let end = start + out[start..].find('}').unwrap();
                let replacement = match lookup(&out[start + 2..end], results) {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                out = format!("{}{replacement}{}", &out[..start], &out[end + 1..]);
            }
            Value::String(out)
        }
        other => other.clone(),
    }
}

/// Returns the contract definition of a successful response of `step`.
fn definition(step: &str) -> Option<&'static str> {
    Some(match step {
        "preview" | "close_preview" | "reduce_allowed_preview" => "OrderPreview",
        "submit" | "replay" | "limit" | "close" | "bracket" | "blocked" | "b_short" => {
            "SubmitIntentResponse"
        }
        "orders" | "orders_filled" | "b_orders" => "OrderList",
        "positions" => "PositionList",
        "fills" => "FillList",
        "accounts" | "accounts_after" => "AccountList",
        "summary" | "connect" | "verify" | "revoke" | "disarm" => "AccountSummary",
        "capabilities" => "TradingCapabilities",
        "amend" | "cancel" | "cancel_again" => "Order",
        "switches" | "switches_empty" => "KillSwitchList",
        "engage" | "release" => "KillSwitchState",
        "audit" | "audit_account" | "audit_b" => "AuditEventList",
        "deployments" => "DeploymentList",
        "deploy" | "disable" | "auto_live" => "Deployment",
        _ => return None,
    })
}

/// Returns the sequential ids (`id-` and six digits) inside `text`.
fn ids_in(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 9 <= bytes.len() {
        if &bytes[i..i + 3] == b"id-" && bytes[i + 3..i + 9].iter().all(u8::is_ascii_digit) {
            out.push(text[i..i + 9].to_owned());
            i += 9;
        } else {
            i += 1;
        }
    }
    out
}

/// Pairs the sequential ids of `golden` and `actual` at the same places
/// into `mapping` (Rust id -> Python id); a pairing that contradicts an
/// earlier one is a problem.
fn align(
    golden: &Value,
    actual: &Value,
    mapping: &mut BTreeMap<String, String>,
    problems: &mut Vec<String>,
) {
    match (golden, actual) {
        (Value::Object(g), Value::Object(a)) => {
            for (key, value) in a {
                if let Some(other) = g.get(key) {
                    align(other, value, mapping, problems);
                }
            }
        }
        (Value::Array(g), Value::Array(a)) => {
            for (x, y) in g.iter().zip(a) {
                align(x, y, mapping, problems);
            }
        }
        (Value::String(g), Value::String(a)) => {
            let (gi, ai) = (ids_in(g), ids_in(a));
            if gi.len() == ai.len() {
                for (python, rust) in gi.into_iter().zip(ai) {
                    let known = mapping
                        .entry(rust.clone())
                        .or_insert_with(|| python.clone());
                    if *known != python {
                        problems.push(format!("id {rust} maps to {known} and {python}"));
                    }
                }
            }
        }
        _ => {}
    }
}

/// Replaces every Rust id of `value` by its Python id from `mapping`.
fn rename(value: &Value, mapping: &BTreeMap<String, String>) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), rename(v, mapping)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|v| rename(v, mapping)).collect()),
        Value::String(text) => {
            let bytes = text.as_bytes();
            let mut out = String::with_capacity(text.len());
            let mut i = 0;
            while i < bytes.len() {
                let candidate = text.get(i..i + 9).filter(|c| ids_in(c).len() == 1);
                if let Some(python) = candidate.and_then(|c| mapping.get(c)) {
                    out.push_str(python);
                    i += 9;
                } else {
                    let ch = text[i..].chars().next().unwrap_or_default();
                    out.push(ch);
                    i += ch.len_utf8().max(1);
                }
            }
            Value::String(out)
        }
        other => other.clone(),
    }
}

/// Removes the audit hash fields (they hash the event ids, which the two
/// services allocate in a different order) from `value`.
fn without_hashes(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| !matches!(k.as_str(), "hash" | "prev_hash"))
                .map(|(k, v)| (k.clone(), without_hashes(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(without_hashes).collect()),
        other => other.clone(),
    }
}

/// Rounds the risk check `observed` texts of `value` that are decimals with
/// more than 20 fractional digits (repeating quotients: Python keeps 28
/// significant digits, `rust_decimal` 28 fractional digits).
fn rounded_observations(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = match (k.as_str(), v) {
                        ("observed", Value::String(text)) => text
                            .parse::<rust_decimal::Decimal>()
                            .ok()
                            .filter(|d| d.scale() > 20)
                            .map_or_else(
                                || v.clone(),
                                |d| json!(d.round_dp(20).normalize().to_string()),
                            ),
                        _ => rounded_observations(v),
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(rounded_observations).collect()),
        other => other.clone(),
    }
}

/// Normalizes Pydantic pattern messages (the Python regex text is long and
/// the Rust validator prints the same text; compare the prefix only).
fn normalize(mut body: Value) -> Value {
    if let Some(errors) = body.get_mut("field_errors").and_then(Value::as_array_mut) {
        for error in errors {
            if let Some(message) = error.get("message").and_then(Value::as_str)
                && message.starts_with("String should match pattern")
            {
                error["message"] = json!("String should match pattern");
            }
        }
    }
    body
}

/// Replays the scenario against the Rust API, compares every response with
/// the Python golden and validates the contract shapes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rust_api_matches_python_goldens() {
    let scenario: Value = serde_json::from_str(SCENARIO).unwrap();
    let goldens: Value = serde_json::from_str(GOLDENS).unwrap();
    let contracts = Contracts::load();
    let test = tokio::task::spawn_blocking(engine).await.unwrap();
    let served = serve(&test.engine).await;
    let client = reqwest::Client::new();
    let tokens = BTreeMap::from([("a", TOKEN_A), ("b", TOKEN_B), ("x", "not-a-token")]);
    let mut results: BTreeMap<String, Value> = BTreeMap::new();
    let mut problems: Vec<String> = Vec::new();
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let steps = scenario["steps"].as_array().unwrap();
    let golden_steps = goldens["steps"].as_array().unwrap();
    assert_eq!(steps.len(), golden_steps.len(), "goldens are stale");
    for (index, (step, golden)) in steps.iter().zip(golden_steps).enumerate() {
        let name = step["name"].as_str().unwrap();
        assert_eq!(golden["name"], name, "goldens are stale");
        if let Some(ms) = step.get("advance_ms").and_then(Value::as_i64) {
            test.clock.advance(ms);
        }
        let code = totp(
            "JBSWY3DPEHPK3PXP",
            joseph_execution_core::ports::Clock::now_ms(test.clock.as_ref()),
        )
        .unwrap();
        let fixed = BTreeMap::from([("$intent", intent_body()), ("$totp", json!(code))]);
        let path = match resolve(&step["path"], &results, &fixed) {
            Value::String(path) => path,
            other => panic!("bad path {other}"),
        };
        let method =
            reqwest::Method::from_bytes(step["method"].as_str().unwrap().as_bytes()).unwrap();
        let mut request = client
            .request(method, format!("{}{path}", served.base))
            .header("X-Trace-Id", format!("golden-{index:03}"));
        if let Some(token) = step.get("token").and_then(Value::as_str) {
            request = request.bearer_auth(tokens[token]);
        }
        if step.get("service").and_then(Value::as_bool) == Some(true) {
            request = request.header("X-Joseph-Service-Token", SERVICE_TOKEN);
        }
        if let Some(key) = step.get("key").and_then(Value::as_str) {
            request = request.header("Idempotency-Key", key);
        }
        if let Some(raw) = step.get("raw").and_then(Value::as_str) {
            request = request
                .header("Content-Type", "application/json")
                .body(raw.to_owned());
        } else if let Some(body) = step.get("body") {
            request = request.json(&resolve(body, &results, &fixed));
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let trace = response
            .headers()
            .get("x-trace-id")
            .map(|v| v.to_str().unwrap().to_owned());
        let text = response.text().await.unwrap();
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        results.insert(name.to_owned(), body.clone());
        if golden["status"].as_u64() != Some(u64::from(status)) {
            problems.push(format!(
                "{name}: status {status} != {}: {body}",
                golden["status"]
            ));
            continue;
        }
        assert_eq!(
            trace.as_deref(),
            golden["trace_id"].as_str(),
            "{name}: trace id"
        );
        align(&golden["body"], &body, &mut ids, &mut problems);
        let expected = rounded_observations(&without_hashes(&normalize(golden["body"].clone())));
        let actual = rounded_observations(&without_hashes(&normalize(rename(&body, &ids))));
        let mut differences = Vec::new();
        diff(&expected, &actual, name, &mut differences);
        problems.extend(differences);
        if let Some(valid) = body.get("chain_valid") {
            assert_eq!(valid, &json!(true), "{name}: the Rust audit chain verifies");
        }
        if status < 300 {
            if let Some(definition) = definition(name) {
                for error in contracts.errors("execution.schema.json", definition, &body) {
                    problems.push(format!("{name}: contract {definition}: {error}"));
                }
            }
        } else if body.is_object() {
            for error in contracts.errors("common.schema.json", "ErrorResponse", &body) {
                problems.push(format!("{name}: contract ErrorResponse: {error}"));
            }
        }
    }
    served.stop().await;
    let mut targets = std::collections::BTreeSet::new();
    for (rust, python) in &ids {
        if !targets.insert(python) {
            problems.push(format!(
                "Python id {python} pairs with several Rust ids ({rust})"
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "{} differences:\n{}",
        problems.len(),
        problems.join("\n")
    );
}
