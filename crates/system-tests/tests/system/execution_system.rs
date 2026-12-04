// SPDX-License-Identifier: AGPL-3.0-only
//! Port of `system-tests/tests/test_execution_system.py`: the manual paper
//! flow, idempotency, kill switch, tenant isolation, audit integrity and the
//! fail-closed LIVE gate.

use std::time::Duration;

use joseph_system_tests::client::IDEMPOTENCY_HEADER;
use joseph_system_tests::values::{dec, decimal, new_key, quantize, wait_for};
use joseph_system_tests::{Api, MOCK_BTC, PAPER, Reply, session};
use serde_json::{Value, json};

use crate::support::{any_check, check_codes, q};

/// Builds a paper order intent: by default a 0.010 BTC market IOC buy at 2x
/// leverage on tenant A's paper account, with `overrides` applied.
fn intent(overrides: &[(&str, Value)]) -> Value {
    let mut body = json!({
        "account_id": PAPER,
        "instrument_id": MOCK_BTC,
        "side": "buy",
        "position_effect": "open",
        "order_type": "market",
        "quantity_base": "0.010",
        "limit_price": null,
        "trigger_price": null,
        "trigger_basis": null,
        "time_in_force": "IOC",
        "reduce_only": false,
        "margin_mode": "isolated",
        "leverage": "2",
        "bracket": null,
        "mode": "PAPER",
        "source": "MANUAL_TICKET",
        "strategy_version_id": null,
        "signal_id": null,
        "expires_at_ms": null,
        "preview_token": null,
    });
    for (key, value) in overrides {
        body[*key] = value.clone();
    }
    body
}

/// Previews `body` (asserting 200) and submits it with its preview token
/// under the idempotency `key` (random when `None`).
fn submit(client: &Api, body: &Value, key: Option<&str>) -> Reply {
    let preview = client.post("/v1/orders/preview", body).expect_json(&[200]);
    let mut body = body.clone();
    body["preview_token"] = preview["preview_token"].clone();
    let key = key.map_or_else(new_key, str::to_owned);
    client.post_with("/v1/orders/intents", &body, &[(IDEMPOTENCY_HEADER, &key)])
}

/// Returns a non-marketable limit price for `side` 7% away from the mark,
/// inside the default 10% band, aligned to the 0.1 BTC tick.
fn resting_price(client: &Api, side: &str) -> String {
    let preview = client
        .post("/v1/orders/preview", &intent(&[]))
        .expect_json(&[200]);
    let factor = if side == "buy" {
        dec("0.93")
    } else {
        dec("1.07")
    };
    quantize(decimal(&preview["mark_price"]) * factor, 1).to_string()
}

/// Returns the orders of the paper account.
fn paper_orders(client: &Api) -> Vec<Value> {
    client
        .get("/v1/orders", &q(&[("account_id", PAPER)]))
        .expect_json(&[200])["orders"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Checks that tenant A has a paper account without LIVE mode and a valid summary.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_paper_account_is_provisioned() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let accounts = execution.get("/v1/accounts", &[]).expect_json(&[200]);
    s.validate("execution.schema.json", "AccountList", &accounts);
    let paper = accounts["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["account_id"] == PAPER)
        .unwrap_or_else(|| panic!("no {PAPER} in {accounts}"));
    assert!(
        !paper["modes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|mode| mode == "LIVE"),
        "{paper}"
    );
    let summary = execution
        .get(&format!("/v1/accounts/{PAPER}/summary"), &[])
        .expect_json(&[200]);
    s.validate("execution.schema.json", "AccountSummary", &summary);
}

/// Checks that preview returns normalized values and a full risk verdict.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_preview_reports_every_risk_check() {
    let Some(s) = session() else { return };
    let preview = s
        .execution()
        .post(
            "/v1/orders/preview",
            &intent(&[("quantity_base", json!("0.0104"))]),
        )
        .expect_json(&[200]);
    s.validate("execution.schema.json", "OrderPreview", &preview);
    assert_eq!(preview["normalized"]["quantity_base"], "0.01");
    for domain in ["MODE", "SIZE", "KILL_SWITCH", "DATA_QUALITY"] {
        assert!(
            any_check(&preview, |c| c["domain"] == domain),
            "{domain}: {preview}"
        );
    }
}

/// Checks that a market buy fills into a position and a reduce-only close flattens it.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_paper_market_order_fills_and_close_flattens() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let body = submit(&execution, &intent(&[]), None).expect_json(&[200, 201]);
    s.validate("execution.schema.json", "SubmitIntentResponse", &body);
    assert_eq!(body["risk"]["decision"], "ALLOW", "{body}");
    let order_id = body["orders"][0]["order_id"].clone();
    assert!(wait_for(Duration::from_secs(15), || {
        paper_orders(&execution)
            .iter()
            .any(|o| o["order_id"] == order_id && o["state"] == "FILLED")
    }));
    let positions = execution
        .get("/v1/positions", &q(&[("account_id", PAPER)]))
        .expect_json(&[200]);
    s.validate("execution.schema.json", "PositionList", &positions);
    let position = positions["positions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["instrument_id"] == MOCK_BTC && p["side"] != "flat")
        .unwrap_or_else(|| panic!("no open BTC position in {positions}"));
    let position_id = position["position_id"].as_str().expect("position id");
    let mut close = json!({
        "fraction": "1",
        "order_type": "market",
        "limit_price": null,
        "preview_token": null,
    });
    let preview = execution
        .post(
            &format!("/v1/positions/{position_id}/close-preview"),
            &close,
        )
        .expect_json(&[200]);
    assert_eq!(preview["normalized"]["reduce_only"], true, "{preview}");
    close["preview_token"] = preview["preview_token"].clone();
    let key = new_key();
    execution
        .post_with(
            &format!("/v1/positions/{position_id}/close"),
            &close,
            &[(IDEMPOTENCY_HEADER, &key)],
        )
        .expect_json(&[200, 201]);
    assert!(wait_for(Duration::from_secs(15), || {
        let rows = execution
            .get("/v1/positions", &q(&[("account_id", PAPER)]))
            .expect_json(&[200]);
        rows["positions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["instrument_id"] == MOCK_BTC)
            .all(|p| {
                p["side"] == "flat" || p["quantity_base"] == "0" || p["quantity_base"] == "0.0"
            })
    }));
    let fills = execution
        .get("/v1/fills", &q(&[("account_id", PAPER)]))
        .expect_json(&[200]);
    s.validate("execution.schema.json", "FillList", &fills);
    assert!(
        fills["fills"].as_array().map_or(0, Vec::len) >= 2,
        "{fills}"
    );
}

/// Checks that the same key and body replays and the same key with another body conflicts.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_idempotency_key_replays_and_conflicts() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let key = new_key();
    let body = intent(&[
        ("order_type", json!("limit")),
        ("limit_price", json!(resting_price(&execution, "buy"))),
        ("time_in_force", json!("GTC")),
    ]);
    let first = submit(&execution, &body, Some(&key)).expect_json(&[200, 201]);
    let preview = execution
        .post("/v1/orders/preview", &body)
        .expect_json(&[200]);
    let mut again_body = body.clone();
    again_body["preview_token"] = preview["preview_token"].clone();
    let again = execution
        .post_with(
            "/v1/orders/intents",
            &again_body,
            &[(IDEMPOTENCY_HEADER, &key)],
        )
        .json();
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!(again["intent"]["intent_id"], first["intent"]["intent_id"]);
    let mut conflict_body = again_body.clone();
    conflict_body["quantity_base"] = json!("0.02");
    let conflict = execution.post_with(
        "/v1/orders/intents",
        &conflict_body,
        &[(IDEMPOTENCY_HEADER, &key)],
    );
    assert_eq!(conflict.status, 409, "{}", conflict.text);
    assert_eq!(conflict.json()["code"], "IDEMPOTENCY_CONFLICT");
    let order_id = first["orders"][0]["order_id"].as_str().expect("order id");
    let cancel = execution
        .post(&format!("/v1/orders/{order_id}/cancel"), &json!({}))
        .json();
    assert!(
        cancel["state"] == "CANCEL_PENDING" || cancel["state"] == "CANCELED",
        "{cancel}"
    );
}

/// Checks that a limit 50% away from the mark is rejected, not silently placed.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_far_limit_is_rejected_by_price_band() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let resting = dec(&resting_price(&execution, "buy"));
    let far = quantize(resting / dec("0.93") * dec("0.5"), 1).to_string();
    let body = submit(
        &execution,
        &intent(&[
            ("order_type", json!("limit")),
            ("limit_price", json!(far)),
            ("time_in_force", json!("GTC")),
        ]),
        None,
    )
    .json();
    assert_eq!(body["orders"], json!([]), "{body}");
    assert_eq!(body["risk"]["decision"], "REJECT", "{body}");
    assert!(any_check(&body, |c| c["check"] == "size.price_band"
        && c["outcome"] == "FAIL"));
}

/// Checks that an engaged global kill switch blocks new exposure.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_kill_switch_blocks_opening_orders() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let engage = json!({
        "scope": "GLOBAL",
        "target_id": null,
        "engage": true,
        "cancel_open_orders": false,
        "flatten_positions": false,
        "reason": "system test drill",
    });
    /// Releases the kill switch even when an assertion fails.
    struct Release<'a>(&'a Api, Value);
    impl Drop for Release<'_> {
        /// Disengages the global kill switch.
        fn drop(&mut self) {
            let mut body = self.1.clone();
            body["engage"] = json!(false);
            body["reason"] = json!("drill complete");
            self.0.post("/v1/risk/kill-switch", &body);
        }
    }
    assert_eq!(execution.post("/v1/risk/kill-switch", &engage).status, 200);
    let _release = Release(&execution, engage.clone());
    let preview = execution
        .post("/v1/orders/preview", &intent(&[]))
        .expect_json(&[200]);
    assert_eq!(preview["allowed"], false, "{preview}");
    assert!(any_check(&preview, |c| c["domain"] == "KILL_SWITCH"
        && c["outcome"] == "FAIL"));
}

/// Checks that LIVE intents are blocked while live trading is disabled.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_live_mode_fails_closed() {
    let Some(s) = session() else { return };
    let preview = s
        .execution()
        .post("/v1/orders/preview", &intent(&[("mode", json!("LIVE"))]))
        .expect_json(&[200]);
    assert_eq!(preview["allowed"], false, "{preview}");
    let codes = check_codes(&preview);
    assert!(
        codes
            .iter()
            .any(|c| c == "LIVE_TRADING_DISABLED" || c == "TRADE_MODE_DISABLED"),
        "{codes:?}"
    );
}

/// Checks that tenant B cannot see or cancel tenant A's orders or read its account.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_tenant_isolation() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let execution_b = s.execution_b();
    let body = intent(&[
        ("order_type", json!("limit")),
        ("limit_price", json!(resting_price(&execution, "buy"))),
        ("time_in_force", json!("GTC")),
    ]);
    let submitted = submit(&execution, &body, None).expect_json(&[200, 201]);
    let order_id = submitted["orders"][0]["order_id"]
        .as_str()
        .expect("order id")
        .to_owned();
    let orders_b = execution_b.get("/v1/orders", &[]).expect_json(&[200]);
    assert!(
        orders_b["orders"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|o| o["order_id"] != order_id.as_str())
    );
    assert_eq!(
        execution_b
            .post(&format!("/v1/orders/{order_id}/cancel"), &json!({}))
            .status,
        404
    );
    assert_eq!(
        execution_b
            .get(&format!("/v1/accounts/{PAPER}/summary"), &[])
            .status,
        404
    );
    execution.post(&format!("/v1/orders/{order_id}/cancel"), &json!({}));
}

/// Checks that audit events validate and the hash chain verifies.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_audit_chain_is_valid() {
    let Some(s) = session() else { return };
    let body = s
        .execution()
        .get("/v1/audit/events", &q(&[("limit", "500")]))
        .expect_json(&[200]);
    s.validate("execution.schema.json", "AuditEventList", &body);
    assert_eq!(body["chain_valid"], true);
    assert!(body["events"].as_array().is_some_and(|e| !e.is_empty()));
}
