// SPDX-License-Identifier: AGPL-3.0-only
//! Helpers shared by several ported test modules.

use std::thread;
use std::time::Duration;

use joseph_system_tests::Api;
use serde_json::{Value, json};

/// Builds owned query pairs from `pairs`.
pub fn q(pairs: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    pairs
        .iter()
        .map(|(name, value)| (*name, (*value).to_owned()))
        .collect()
}

/// Submits a script scan with `conditions` (and optional `market_type`) and
/// polls it until it leaves `pending`/`running`, asserting `complete`.
pub fn run_scan(market: &Api, venue: &str, market_type: Option<&str>, conditions: Value) -> Value {
    let mut body = json!({"venue": venue, "conditions": conditions});
    if let Some(market_type) = market_type {
        body["market_type"] = json!(market_type);
    }
    let mut job = market.post("/v1/script-scans", &body).expect_json(&[202]);
    for _ in 0..200 {
        let id = job["job_id"].as_str().unwrap_or_default().to_owned();
        job = market
            .get(&format!("/v1/script-scans/{id}"), &[])
            .expect_json(&[200]);
        if job["status"] != "pending" && job["status"] != "running" {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(job["status"], "complete", "{job}");
    job
}

/// Returns the instrument ids of the rows in `rows`.
pub fn instrument_ids(rows: &Value) -> Vec<String> {
    rows.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["instrument_id"].as_str().map(str::to_owned))
        .collect()
}

/// Returns the risk check named `name` of a preview or submit result.
///
/// # Panics
///
/// Panics when the result has no such check.
pub fn check<'a>(result: &'a Value, name: &str) -> &'a Value {
    result["risk"]["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|c| c["check"] == name))
        .unwrap_or_else(|| panic!("no {name} check in {result}"))
}

/// Returns whether any risk check of `result` satisfies `predicate`.
pub fn any_check(result: &Value, predicate: impl Fn(&Value) -> bool) -> bool {
    result["risk"]["checks"]
        .as_array()
        .is_some_and(|checks| checks.iter().any(predicate))
}

/// Returns the `code` of every risk check of `result` (absent codes skipped).
pub fn check_codes(result: &Value) -> Vec<String> {
    result["risk"]["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["code"].as_str().map(str::to_owned))
        .collect()
}
