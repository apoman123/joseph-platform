// SPDX-License-Identifier: AGPL-3.0-only
//! Port of `system-tests/tests/test_live_arming_system.py`: server-side
//! LIVE arming with the global gate open.
//!
//! The `live` execution engine runs the stock entry point with
//! `JOSEPH_LIVE_TRADING_ENABLED=true`, a step-up TOTP secret and no venue or
//! broker credentials, so no account can become LIVE-capable and nothing is
//! ever sent to a venue. Arming and LIVE orders are therefore refused by the
//! account checks that follow the (open) gate, and the gate code
//! `LIVE_TRADING_DISABLED` never appears.

use joseph_system_tests::client::IDEMPOTENCY_HEADER;
use joseph_system_tests::clock::now_ms;
use joseph_system_tests::totp::totp;
use joseph_system_tests::values::{new_key, text};
use joseph_system_tests::{Api, PAPER, Reply, STEP_UP_SECRET, Session, TWD_PAPER, session};
use serde_json::{Value, json};

use crate::support::{check, check_codes, q};

/// Returns the broker account number (the only field a connection takes)
/// of `broker`.
fn broker_account(broker: &str) -> &'static str {
    match broker {
        "ibkr" => "DU1234567",
        "sinopac" => "9A95-0000000",
        "cathay" => "8888-0000000",
        other => panic!("unknown broker {other}"),
    }
}

/// Returns the capability note explaining why `broker` cannot trade here.
fn why_unavailable(broker: &str) -> &'static str {
    match broker {
        "ibkr" => "JOSEPH_IBKR_ENABLED=false",
        "sinopac" => "JOSEPH_SINOPAC_ENABLED=false",
        "cathay" => "Awaiting the Cathay API SDK",
        other => panic!("unknown broker {other}"),
    }
}

/// Returns a currently valid step-up code of the `live` engine.
fn code() -> String {
    totp(STEP_UP_SECRET, now_ms()).expect("the step-up secret is base32")
}

/// Requests LIVE arming of `account_id`: by default with a valid step-up
/// code, the risk acknowledged and one hour, with `overrides` applied.
fn arm(client: &Api, account_id: &str, overrides: &[(&str, Value)]) -> Reply {
    let mut body = json!({
        "step_up_code": code(),
        "acknowledge_risk": true,
        "duration_ms": 3_600_000,
    });
    for (key, value) in overrides {
        body[*key] = value.clone();
    }
    client.post(&format!("/v1/accounts/{account_id}/live-consent"), &body)
}

/// Asserts that `reply` is a contract error with `status` and `code`, and
/// returns its message.
fn refused(s: &Session, reply: &Reply, status: u16, code: &str) -> String {
    let body = reply.expect_json(&[status]);
    s.validate("common.schema.json", "ErrorResponse", &body);
    assert_eq!(body["code"], code, "{body}");
    text(&body["message"]).to_owned()
}

/// Connects a `broker` account by its account number (no secrets) and
/// returns its (pending) summary.
fn connect(s: &Session, client: &Api, broker: &str) -> Value {
    let summary = client
        .post(
            "/v1/accounts/connect/start",
            &json!({
                "venue": broker,
                "label": format!("{broker} account"),
                "credentials": {"account": broker_account(broker)},
                "withdrawal_permission_disabled": true,
            }),
        )
        .expect_json(&[201]);
    s.validate("execution.schema.json", "AccountSummary", &summary);
    summary
}

/// Builds a manual LIVE limit buy of 0.010 BTC at 50000 on `account_id`.
fn live_intent(account_id: &str) -> Value {
    json!({
        "account_id": account_id,
        "instrument_id": "mock:perp:BTCUSD",
        "side": "buy",
        "position_effect": "open",
        "order_type": "limit",
        "quantity_base": "0.010",
        "limit_price": "50000.0",
        "time_in_force": "GTC",
        "reduce_only": false,
        "leverage": "2",
        "mode": "LIVE",
        "source": "MANUAL_TICKET",
    })
}

/// Checks that paper accounts never trade LIVE: 403 TRADE_MODE_DISABLED.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_arming_a_paper_account_is_refused() {
    let Some(s) = session() else { return };
    let Some(live) = s.live() else { return };
    for account_id in [PAPER, TWD_PAPER] {
        let message = refused(&s, &arm(&live, account_id, &[]), 403, "TRADE_MODE_DISABLED");
        assert!(
            message.contains("paper accounts never trade LIVE"),
            "{message}"
        );
    }
    let summary = live
        .get(&format!("/v1/accounts/{PAPER}/summary"), &[])
        .expect_json(&[200]);
    s.validate("execution.schema.json", "AccountSummary", &summary);
    assert!(summary["live_armed_until_ms"].is_null(), "{summary}");
}

/// Checks that a pending (then unavailable) `broker` account cannot be armed.
fn arming_an_unverified_account_is_refused(s: &Session, live: &Api, broker: &str) {
    let account = connect(s, live, broker);
    let account_id = text(&account["account_id"]).to_owned();
    assert_eq!(account["status"], "PENDING_VERIFICATION");
    assert_eq!(account["modes"], json!([]));
    let message = refused(s, &arm(live, &account_id, &[]), 403, "TRADE_MODE_DISABLED");
    assert!(message.contains("verify the account first"), "{message}");
    refused(
        s,
        &arm(live, &account_id, &[("step_up_code", json!("000000"))]),
        403,
        "STEP_UP_REQUIRED",
    );
    refused(
        s,
        &arm(live, &account_id, &[("duration_ms", json!(86_400_000))]),
        422,
        "VALIDATION_FAILED",
    );
    // Verifying a gated broker reaches no gateway and grants no LIVE;
    // Cathay fails closed until its SDK exists.
    let verified = live
        .post_empty(&format!("/v1/accounts/{account_id}/verify"))
        .json();
    s.validate("execution.schema.json", "AccountSummary", &verified);
    assert_eq!(verified["status"], "TRADING_UNAVAILABLE");
    assert_eq!(verified["modes"], json!([]));
    let capabilities = &verified["capabilities"];
    assert_eq!(capabilities["status"], "TRADING_UNAVAILABLE");
    assert!(
        capabilities["notes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|note| note
                .as_str()
                .is_some_and(|n| n.contains(why_unavailable(broker)))),
        "{capabilities}"
    );
    let message = refused(s, &arm(live, &account_id, &[]), 403, "TRADE_MODE_DISABLED");
    assert!(message.contains("TRADING_UNAVAILABLE"), "{message}");
    let disarmed = live
        .delete(&format!("/v1/accounts/{account_id}/live-consent"))
        .expect_json(&[200]);
    s.validate("execution.schema.json", "AccountSummary", &disarmed);
    assert!(disarmed["live_armed_until_ms"].is_null(), "{disarmed}");
    let events = live
        .get("/v1/audit/events", &q(&[("limit", "500")]))
        .expect_json(&[200]);
    s.validate("execution.schema.json", "AuditEventList", &events);
    assert_eq!(events["chain_valid"], true);
    let denied = events["events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|event| {
            event["action"] == "live_arming.denied" && event["entity_id"] == account_id.as_str()
        })
        .count();
    assert_eq!(denied, 4);
}

/// Checks the unverified-account refusals for `cathay` (`[cathay]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_arming_an_unverified_account_is_refused_cathay() {
    let Some(s) = session() else { return };
    let Some(live) = s.live() else { return };
    arming_an_unverified_account_is_refused(&s, &live, "cathay");
}

/// Checks the unverified-account refusals for `ibkr` (`[ibkr]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_arming_an_unverified_account_is_refused_ibkr() {
    let Some(s) = session() else { return };
    let Some(live) = s.live() else { return };
    arming_an_unverified_account_is_refused(&s, &live, "ibkr");
}

/// Checks the unverified-account refusals for `sinopac` (`[sinopac]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_arming_an_unverified_account_is_refused_sinopac() {
    let Some(s) = session() else { return };
    let Some(live) = s.live() else { return };
    arming_an_unverified_account_is_refused(&s, &live, "sinopac");
}

/// Checks that, with the gate open, an unarmed manual LIVE order on
/// `account_id` is still blocked.
fn unarmed_live_order_is_refused(s: &Session, live: &Api, account_id: &str) {
    let body = live_intent(account_id);
    let preview = live.post("/v1/orders/preview", &body).expect_json(&[200]);
    s.validate("execution.schema.json", "OrderPreview", &preview);
    assert_eq!(preview["allowed"], false, "{preview}");
    let mode = check(&preview, "mode.allowed");
    assert_eq!(mode["outcome"], "FAIL", "{mode}");
    assert_eq!(mode["code"], "TRADE_MODE_DISABLED", "{mode}");
    assert!(
        !check_codes(&preview)
            .iter()
            .any(|c| c == "LIVE_TRADING_DISABLED")
    );
    let key = new_key();
    let unpreviewed = live.post_with("/v1/orders/intents", &body, &[(IDEMPOTENCY_HEADER, &key)]);
    let message = refused(s, &unpreviewed, 400, "PREVIEW_REQUIRED");
    assert!(message.contains("previewed"), "{message}");
    let mut previewed = body.clone();
    previewed["preview_token"] = preview["preview_token"].clone();
    let key = new_key();
    let result = live
        .post_with(
            "/v1/orders/intents",
            &previewed,
            &[(IDEMPOTENCY_HEADER, &key)],
        )
        .expect_json(&[200, 201]);
    s.validate("execution.schema.json", "SubmitIntentResponse", &result);
    assert!(
        result["risk"]["decision"] == "REJECT" || result["risk"]["decision"] == "BLOCK",
        "{result}"
    );
    assert_eq!(result["orders"], json!([]));
    assert_eq!(
        check(&result, "mode.allowed")["code"],
        "TRADE_MODE_DISABLED"
    );
    let orders = live
        .get("/v1/orders", &q(&[("account_id", account_id)]))
        .expect_json(&[200]);
    assert!(
        orders["orders"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|o| o["mode"] != "LIVE"),
        "{orders}"
    );
}

/// Checks the unarmed LIVE order refusal on the paper account (`[paper]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_unarmed_live_order_is_refused_past_the_open_gate_paper() {
    let Some(s) = session() else { return };
    let Some(live) = s.live() else { return };
    unarmed_live_order_is_refused(&s, &live, PAPER);
}

/// Checks the unarmed LIVE order refusal on a new IBKR account (`[unverified]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_unarmed_live_order_is_refused_past_the_open_gate_unverified() {
    let Some(s) = session() else { return };
    let Some(live) = s.live() else { return };
    let account_id = text(&connect(&s, &live, "ibkr")["account_id"]).to_owned();
    unarmed_live_order_is_refused(&s, &live, &account_id);
}

/// Checks that with the gate closed, paper and broker accounts cannot be armed.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_gate_closed_engine_refuses_arming() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    refused(&s, &arm(&execution, PAPER, &[]), 403, "TRADE_MODE_DISABLED");
    let account_id = text(&connect(&s, &execution, "ibkr")["account_id"]).to_owned();
    // No step-up secret is configured there: every code fails closed.
    refused(
        &s,
        &arm(&execution, &account_id, &[]),
        403,
        "STEP_UP_REQUIRED",
    );
}
