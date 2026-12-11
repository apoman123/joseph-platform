// SPDX-License-Identifier: MIT
//! Port of `system-tests/tests/test_alerts_system.py`: alert jobs evaluated
//! on the DEMO venue's live stream.
//!
//! A quick price alert that fires only once must fire on live prices and
//! become Triggered; a built-in alert script with the once-per-bar
//! frequency must fire on the forming bar; a job past its expiry must
//! become Expired and stop firing.

use std::thread;
use std::time::{Duration, Instant};

use joseph_system_tests::clock::now_ms;
use joseph_system_tests::{Api, MOCK_BTC, session};
use serde_json::{Value, json};

use crate::support::q;

/// Longest wait for a live job to change state.
const WAIT: Duration = Duration::from_secs(90);

/// Creates an enabled one-minute alert job of `fields` on the DEMO BTC perp.
fn create(market: &Api, fields: Value) -> Value {
    let mut body = json!({"instrument_id": MOCK_BTC, "tf": "1m", "enabled": true});
    body.as_object_mut()
        .expect("object")
        .extend(fields.as_object().expect("object").clone());
    market.post("/v1/script-alerts", &body).expect_json(&[201])
}

/// Polls job `job_id` until `done` accepts it.
fn wait_for(market: &Api, job_id: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let jobs = market.get("/v1/script-alerts", &[]).expect_json(&[200]);
        let job = jobs
            .as_array()
            .into_iter()
            .flatten()
            .find(|job| job["job_id"] == job_id)
            .cloned()
            .unwrap_or_else(|| panic!("no job {job_id} in {jobs}"));
        if done(&job) {
            return job;
        }
        assert!(Instant::now() < deadline, "job never got there: {job}");
        thread::sleep(Duration::from_millis(500));
    }
}

/// Returns the tenant's alert signals of job `job_id`.
fn signals_of(market: &Api, job_id: &str) -> Vec<Value> {
    let listing = market
        .get(
            "/v1/signals",
            &q(&[("kind", "CUSTOM_ALERT"), ("limit", "500")]),
        )
        .expect_json(&[200]);
    listing["signals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|signal| {
            signal["dedupe_key"]
                .as_str()
                .is_some_and(|key| key.contains(job_id))
        })
        .cloned()
        .collect()
}

/// Checks that an only-once price alert fires on live prices and triggers.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_only_once_price_alert_fires_on_live_prices() {
    let Some(s) = session() else { return };
    let market = s.market();
    let job = create(
        &market,
        json!({
            "condition": "price",
            "price": {"operator": "greater_than", "value": "0"},
            "frequency": "only_once",
            "message": "{{ticker}} {{interval}} live at {{close}}",
        }),
    );
    assert_eq!(job["title"], "Price greater than 0");
    let id = job["job_id"].as_str().expect("job id").to_owned();
    let fired = wait_for(&market, &id, |job| job["state"] == "triggered");
    assert_eq!(fired["emitted"], 1, "{fired}");
    assert!(fired["last_fired_ms"].as_i64().is_some(), "{fired}");
    let signals = signals_of(&market, &id);
    assert_eq!(signals.len(), 1, "{signals:?}");
    let signal = &signals[0];
    assert_eq!(signal["strategy_id"], "price-alert");
    assert_eq!(signal["mode"], "ALERT_ONLY");
    assert!(
        signal["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("BTCUSD 1m live at ")),
        "{signal}"
    );
    let deleted = market.delete(&format!("/v1/script-alerts/{id}"));
    assert_eq!(deleted.status, 204, "{}", deleted.text);
}

/// Checks that a once-per-bar script alert fires on the forming bar.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_once_per_bar_script_alert_fires_on_the_forming_bar() {
    let Some(s) = session() else { return };
    let market = s.market();
    let job = create(
        &market,
        json!({
            "script_id": "builtin:channel",
            "version": 0,
            "history_bars": 20,
            "inputs": {"lower": 0, "upper": 1e12, "condition": "inside"},
            "frequency": "once_per_bar",
        }),
    );
    let id = job["job_id"].as_str().expect("job id").to_owned();
    let fired = wait_for(&market, &id, |job| job["emitted"].as_i64() >= Some(1));
    assert_eq!(fired["state"], "active", "{fired}");
    let signals = signals_of(&market, &id);
    assert!(!signals.is_empty());
    let signal = &signals[0];
    assert_eq!(signal["strategy_id"], "builtin:channel");
    // The bar was still forming when the alert fired.
    assert!(
        signal["bar_close_ms"].as_u64() > signal["evaluated_at_ms"].as_u64(),
        "{signal}"
    );
    // Once per bar: the bar of a fire never fires again.
    let bars: Vec<&Value> = signals
        .iter()
        .map(|signal| &signal["bar_start_ms"])
        .collect();
    let mut unique = bars.clone();
    unique.dedup();
    assert_eq!(bars.len(), unique.len(), "{signals:?}");
    let deleted = market.delete(&format!("/v1/script-alerts/{id}"));
    assert_eq!(deleted.status, 204, "{}", deleted.text);
}

/// Checks that a job past its expiry becomes Expired and stops firing.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_expired_alert_stops_firing() {
    let Some(s) = session() else { return };
    let market = s.market();
    let job = create(
        &market,
        json!({
            "condition": "price",
            "price": {"operator": "greater_than", "value": "0"},
            "frequency": "every_time",
            "expires_ms": now_ms() + 4_000,
        }),
    );
    let id = job["job_id"].as_str().expect("job id").to_owned();
    let expired = wait_for(&market, &id, |job| job["state"] == "expired");
    let count = signals_of(&market, &id).len();
    assert_eq!(expired["emitted"].as_u64(), Some(count as u64), "{expired}");
    thread::sleep(Duration::from_secs(3));
    assert_eq!(signals_of(&market, &id).len(), count);
    let deleted = market.delete(&format!("/v1/script-alerts/{id}"));
    assert_eq!(deleted.status, 204, "{}", deleted.text);
}
