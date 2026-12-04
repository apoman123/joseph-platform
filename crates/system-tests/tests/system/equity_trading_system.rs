// SPDX-License-Identifier: AGPL-3.0-only
//! Port of `system-tests/tests/test_equity_trading_system.py`: securities
//! paper trading against the real market engine.
//!
//! The DEMO stock `mock:stock:ACME` follows XNYS. Session rules run on
//! execution engines whose clock is pinned to known New York times in the
//! past ([`ClockedEngine`]), so results do not depend on whether the
//! exchange is open while the suite runs. Clock-independent rules run on the
//! main (wall-clock) instance. TWSE tick-ladder and price-limit refusals are
//! covered by the execution engine's own tests (no DEMO Taiwan listing).

use std::thread;
use std::time::{Duration, Instant};

use joseph_system_tests::client::IDEMPOTENCY_HEADER;
use joseph_system_tests::clock::ny_ms;
use joseph_system_tests::values::{dec, decimal, new_key, quantize, text};
use joseph_system_tests::{ACME, Api, ClockedEngine, MOCK_BTC, PAPER, Session, TWD_PAPER, session};
use serde_json::{Value, json};

use crate::support::{check, q};

/// In session: Wed 18 Nov 2026 10:00 ET (15:00 UTC); the close is 21:00 UTC.
fn wednesday_10_00() -> i64 {
    ny_ms(2026, 11, 18, 10, 0)
}

/// Wed 18 Nov 2026 16:00 ET, the XNYS close.
fn wednesday_close() -> i64 {
    ny_ms(2026, 11, 18, 16, 0)
}

/// Thu 19 Nov 2026 09:30 ET, the T+1 settlement time of a Wednesday fill.
fn thursday_open() -> i64 {
    ny_ms(2026, 11, 19, 9, 30)
}

/// Builds a paper ACME limit DAY buy of 10 shares with `overrides` applied
/// (the default `limit_price` is null).
fn intent(overrides: &[(&str, Value)]) -> Value {
    let mut body = json!({
        "account_id": PAPER,
        "instrument_id": ACME,
        "side": "buy",
        "position_effect": "open",
        "order_type": "limit",
        "quantity_base": "10",
        "limit_price": null,
        "time_in_force": "DAY",
        "reduce_only": false,
        "leverage": "1",
        "mode": "PAPER",
        "source": "MANUAL_TICKET",
    });
    for (key, value) in overrides {
        body[*key] = value.clone();
    }
    body
}

/// Previews `body` on `client`, asserting a 200 response that validates.
fn preview(s: &Session, client: &Api, body: &Value) -> Value {
    let preview = client.post("/v1/orders/preview", body).expect_json(&[200]);
    s.validate("execution.schema.json", "OrderPreview", &preview);
    preview
}

/// Previews and submits `body` on `client`, asserting that both succeed.
fn submit(s: &Session, client: &Api, body: &Value) -> Value {
    let preview = preview(s, client, body);
    let mut body = body.clone();
    body["preview_token"] = preview["preview_token"].clone();
    let key = new_key();
    let result = client
        .post_with("/v1/orders/intents", &body, &[(IDEMPOTENCY_HEADER, &key)])
        .expect_json(&[200, 201]);
    s.validate("execution.schema.json", "SubmitIntentResponse", &result);
    result
}

/// Returns a buy limit 5% under the ACME mark (inside the 10% band),
/// aligned to the 0.01 tick.
fn resting_buy(s: &Session, client: &Api) -> String {
    let probe = preview(s, client, &intent(&[("order_type", json!("market"))]));
    quantize(decimal(&probe["mark_price"]) * dec("0.95"), 2).to_string()
}

/// Returns order `order_id` of the USD paper account.
fn order(client: &Api, order_id: &str) -> Value {
    let orders = client
        .get("/v1/orders", &q(&[("account_id", PAPER)]))
        .expect_json(&[200]);
    orders["orders"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|o| o["order_id"] == order_id)
        .cloned()
        .unwrap_or_else(|| panic!("no order {order_id}"))
}

/// Polls order `order_id` until its state is in `states` (15 s at most) and
/// returns the last observed state.
fn wait_state(client: &Api, order_id: &str, states: &[&str]) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut state = String::new();
    while Instant::now() < deadline {
        state = text(&order(client, order_id)["state"]).to_owned();
        if states.contains(&state.as_str()) {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
    state
}

/// Fetches and validates the summary of `account_id`.
fn summary(s: &Session, client: &Api, account_id: &str) -> Value {
    let summary = client
        .get(&format!("/v1/accounts/{account_id}/summary"), &[])
        .expect_json(&[200]);
    s.validate("execution.schema.json", "AccountSummary", &summary);
    summary
}

/// Returns `(outcome, code)` of a risk check.
fn outcome_code(check: &Value) -> (String, String) {
    (
        check["outcome"].as_str().unwrap_or_default().to_owned(),
        check["code"].as_str().unwrap_or_default().to_owned(),
    )
}

/// Returns the pair `(outcome, code)` as owned strings.
fn pair(outcome: &str, code: &str) -> (String, String) {
    (outcome.to_owned(), code.to_owned())
}

// Clock-independent rules (main instance, wall clock).

/// Checks that tenant A also has a TWD cash paper account for TWSE securities.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_twd_paper_account_is_provisioned() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let accounts = execution.get("/v1/accounts", &[]).expect_json(&[200]);
    s.validate("execution.schema.json", "AccountList", &accounts);
    let by_id = |id: &str| {
        accounts["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["account_id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no {id} in {accounts}"))
    };
    let twd = by_id(TWD_PAPER);
    assert_eq!(twd["currency"], "TWD");
    assert_eq!(twd["venue"], "mock");
    assert!(
        !twd["modes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m == "LIVE")
    );
    assert_eq!(by_id(PAPER)["currency"], "USD");
    let summary = summary(&s, &execution, TWD_PAPER);
    assert_eq!(decimal(&summary["settled_cash"]), dec("3000000"));
    assert_eq!(summary["capabilities"]["cash_account"], true);
    assert_eq!(summary["capabilities"]["currencies"], json!(["TWD"]));
}

/// Checks that USD stocks need the USD account and TWSE listings the TWD one.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_paper_accounts_route_by_currency() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let twd = preview(
        &s,
        &execution,
        &intent(&[
            ("account_id", json!(TWD_PAPER)),
            ("limit_price", json!("150")),
        ]),
    );
    let routing = check(&twd, "routing.venue");
    assert_eq!(outcome_code(routing), pair("FAIL", "UNSUPPORTED"));
    assert!(
        text(&routing["message"]).contains("TWD securities only"),
        "{routing}"
    );
    let twse = preview(
        &s,
        &execution,
        &intent(&[
            ("instrument_id", json!("twse:stock:2330")),
            ("limit_price", json!("600")),
        ]),
    );
    let routing = check(&twse, "routing.venue");
    assert_eq!(outcome_code(routing), pair("FAIL", "UNSUPPORTED"));
    assert!(
        text(&routing["message"]).contains("Use the TWD paper account"),
        "{routing}"
    );
    assert_eq!(twd["allowed"], false);
    assert_eq!(twse["allowed"], false);
}

/// Checks that DAY and outside-RTH need an exchange; the DEMO perp has none.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_day_orders_are_refused_on_24x7_markets() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let perp = |extra: (&str, Value)| {
        intent(&[
            ("instrument_id", json!(MOCK_BTC)),
            ("order_type", json!("market")),
            ("quantity_base", json!("0.010")),
            ("time_in_force", json!("GTC")),
            extra,
        ])
    };
    for extra in [
        ("time_in_force", json!("DAY")),
        ("outside_rth", json!(true)),
    ] {
        let preview = preview(&s, &execution, &perp(extra));
        assert_eq!(preview["allowed"], false, "{preview}");
        let session_check = check(&preview, "market.session");
        assert_eq!(
            outcome_code(session_check),
            pair("FAIL", "UNSUPPORTED_ORDER_TYPE")
        );
    }
    let result = submit(&s, &execution, &perp(("time_in_force", json!("DAY"))));
    assert_eq!(result["risk"]["decision"], "REJECT", "{result}");
    assert_eq!(result["orders"], json!([]));
}

/// Checks that the paper simulator offers no extended hours, so ACME refuses it.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_paper_account_cannot_flag_outside_rth() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let price = resting_buy(&s, &execution);
    let preview = preview(
        &s,
        &execution,
        &intent(&[("limit_price", json!(price)), ("outside_rth", json!(true))]),
    );
    let session_check = check(&preview, "market.session");
    assert_eq!(
        outcome_code(session_check),
        pair("FAIL", "UNSUPPORTED_ORDER_TYPE")
    );
    assert_eq!(preview["normalized"]["outside_rth"], true);
}

// Session rules at pinned times (clocked instances).

/// Checks that a Wednesday DAY limit rests until 16:00 ET and then expires.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_day_limit_rests_in_session_and_expires_at_the_close() {
    let Some(s) = session() else { return };
    let Some(clocked) = s.clocked() else { return };
    let client = &clocked.client;
    clocked.set_clock(wednesday_10_00());
    let body = intent(&[("limit_price", json!(resting_buy(&s, client)))]);
    let preview = preview(&s, client, &body);
    let session_check = check(&preview, "market.session");
    assert_eq!(session_check["outcome"], "PASS", "{session_check}");
    assert_eq!(
        session_check["message"],
        "Market open until 2026-11-18 21:00 UTC."
    );
    assert_eq!(preview["allowed"], true);
    let result = submit(&s, client, &body);
    assert_eq!(result["risk"]["decision"], "ALLOW", "{result}");
    let order_id = text(&result["orders"][0]["order_id"]).to_owned();
    assert_eq!(
        wait_state(client, &order_id, &["ACKNOWLEDGED"]),
        "ACKNOWLEDGED"
    );
    clocked.set_clock(wednesday_close() - 60_000);
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(order(client, &order_id)["state"], "ACKNOWLEDGED");
    clocked.set_clock(wednesday_close());
    assert_eq!(wait_state(client, &order_id, &["EXPIRED"]), "EXPIRED");
    let orders = client
        .get("/v1/orders", &q(&[("account_id", PAPER)]))
        .expect_json(&[200]);
    s.validate("execution.schema.json", "OrderList", &orders);
}

/// Checks that a Wednesday buy fills at once and its cash settles at Thursday's open.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_in_session_fill_settles_t_plus_one() {
    let Some(s) = session() else { return };
    let Some(clocked) = s.clocked() else { return };
    let client = &clocked.client;
    clocked.set_clock(wednesday_10_00());
    let before = summary(&s, client, PAPER);
    let settled_before = decimal(&before["settled_cash"]);
    let unsettled_before = decimal(&before["unsettled_cash"]);
    let result = submit(
        &s,
        client,
        &intent(&[
            ("order_type", json!("market")),
            ("time_in_force", json!("IOC")),
        ]),
    );
    assert_eq!(result["risk"]["decision"], "ALLOW", "{result}");
    let order_id = text(&result["orders"][0]["order_id"]).to_owned();
    assert_eq!(wait_state(client, &order_id, &["FILLED"]), "FILLED");
    let fills = client
        .get("/v1/fills", &q(&[("account_id", PAPER)]))
        .expect_json(&[200]);
    s.validate("execution.schema.json", "FillList", &fills);
    let matching: Vec<&Value> = fills["fills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["order_id"] == order_id.as_str())
        .collect();
    assert_eq!(matching.len(), 1, "{matching:?}");
    let fill = matching[0];
    assert_eq!(fill["ts_ms"].as_i64(), Some(wednesday_10_00()));
    let cost = decimal(&fill["price"]) * decimal(&fill["quantity_base"]) + decimal(&fill["fee"]);
    let filled = summary(&s, client, PAPER);
    assert_eq!(decimal(&filled["settled_cash"]), settled_before);
    assert_eq!(decimal(&filled["unsettled_cash"]), unsettled_before - cost);
    let position = filled["positions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["instrument_id"] == ACME)
        .unwrap_or_else(|| panic!("no ACME position in {filled}"));
    assert!(
        decimal(&position["quantity_base"]) >= dec("10"),
        "{position}"
    );
    clocked.set_clock(thursday_open() - 60_000);
    let pending = summary(&s, client, PAPER);
    assert_eq!(decimal(&pending["settled_cash"]), settled_before);
    clocked.set_clock(thursday_open());
    let settled = summary(&s, client, PAPER);
    assert_eq!(decimal(&settled["settled_cash"]), settled_before - cost);
    assert_eq!(decimal(&settled["unsettled_cash"]), unsettled_before);
}

/// Checks that, closed at `now_ms`, market orders and IOC are refused (next
/// open `next_open`) while a DAY limit rests.
fn closed_market_refuses_market_and_ioc_orders(
    clocked: &ClockedEngine,
    s: &Session,
    now_ms: i64,
    next_open: &str,
) {
    let client = &clocked.client;
    clocked.set_clock(now_ms);
    let market_order = submit(
        s,
        client,
        &intent(&[
            ("order_type", json!("market")),
            ("time_in_force", json!("IOC")),
        ]),
    );
    assert_eq!(market_order["risk"]["decision"], "REJECT", "{market_order}");
    assert_eq!(market_order["orders"], json!([]));
    let session_check = check(&market_order, "market.session");
    assert_eq!(
        outcome_code(session_check),
        pair("FAIL", "VENUE_UNAVAILABLE")
    );
    assert!(
        text(&session_check["message"]).contains(&format!("until the next open ({next_open})")),
        "{session_check}"
    );
    let price = resting_buy(s, client);
    let ioc = preview(
        s,
        client,
        &intent(&[
            ("limit_price", json!(price)),
            ("time_in_force", json!("IOC")),
        ]),
    );
    assert_eq!(ioc["allowed"], false, "{ioc}");
    assert_eq!(
        outcome_code(check(&ioc, "market.session")),
        pair("FAIL", "UNSUPPORTED_ORDER_TYPE")
    );
    let resting = submit(s, client, &intent(&[("limit_price", json!(price))]));
    assert_eq!(resting["risk"]["decision"], "ALLOW", "{resting}");
    let session_check = check(&resting, "market.session");
    assert_eq!(session_check["outcome"], "WARN", "{session_check}");
    assert!(
        text(&session_check["message"])
            .contains(&format!("rests until the next open ({next_open})")),
        "{session_check}"
    );
    let order_id = text(&resting["orders"][0]["order_id"]).to_owned();
    assert_eq!(
        wait_state(client, &order_id, &["ACKNOWLEDGED"]),
        "ACKNOWLEDGED"
    );
    client.post(&format!("/v1/orders/{order_id}/cancel"), &json!({}));
}

/// Checks the closed-market rules on a weeknight (`[weeknight]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_closed_market_refuses_market_and_ioc_orders_weeknight() {
    let Some(s) = session() else { return };
    let Some(clocked) = s.clocked() else { return };
    closed_market_refuses_market_and_ioc_orders(
        &clocked,
        &s,
        ny_ms(2026, 11, 17, 18, 0),
        "2026-11-18 14:30 UTC",
    );
}

/// Checks the closed-market rules on a weekend (`[weekend]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_closed_market_refuses_market_and_ioc_orders_weekend() {
    let Some(s) = session() else { return };
    let Some(clocked) = s.clocked() else { return };
    closed_market_refuses_market_and_ioc_orders(
        &clocked,
        &s,
        ny_ms(2026, 11, 14, 12, 0),
        "2026-11-16 14:30 UTC",
    );
}

/// Checks the closed-market rules on Labor Day (`[labor-day]`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_closed_market_refuses_market_and_ioc_orders_labor_day() {
    let Some(s) = session() else { return };
    let Some(clocked) = s.clocked() else { return };
    closed_market_refuses_market_and_ioc_orders(
        &clocked,
        &s,
        ny_ms(2026, 9, 7, 11, 0),
        "2026-09-08 13:30 UTC",
    );
}

/// Checks that with `queue`, a weekend market DAY order fills at Monday's open.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_queue_policy_queues_a_closed_market_day_order_for_the_open() {
    let Some(s) = session() else { return };
    let Some(queue) = s.clocked_queue() else {
        return;
    };
    let client = &queue.client;
    queue.set_clock(ny_ms(2026, 11, 14, 12, 0));
    let ioc = preview(
        &s,
        client,
        &intent(&[
            ("order_type", json!("market")),
            ("time_in_force", json!("IOC")),
        ]),
    );
    let session_check = check(&ioc, "market.session");
    assert_eq!(
        outcome_code(session_check),
        pair("FAIL", "UNSUPPORTED_ORDER_TYPE")
    );
    assert!(
        text(&session_check["message"]).contains("submit the market order as DAY"),
        "{session_check}"
    );
    let queued = submit(&s, client, &intent(&[("order_type", json!("market"))]));
    assert_eq!(queued["risk"]["decision"], "ALLOW", "{queued}");
    let session_check = check(&queued, "market.session");
    assert_eq!(session_check["outcome"], "WARN", "{session_check}");
    assert!(
        text(&session_check["message"])
            .contains("queues as DAY for the next open (2026-11-16 14:30 UTC)"),
        "{session_check}"
    );
    let order_id = text(&queued["orders"][0]["order_id"]).to_owned();
    assert_eq!(
        wait_state(client, &order_id, &["ACKNOWLEDGED"]),
        "ACKNOWLEDGED"
    );
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(order(client, &order_id)["state"], "ACKNOWLEDGED");
    let monday_open = ny_ms(2026, 11, 16, 9, 30);
    queue.set_clock(monday_open);
    assert_eq!(wait_state(client, &order_id, &["FILLED"]), "FILLED");
    let fills = client
        .get("/v1/fills", &q(&[("account_id", PAPER)]))
        .expect_json(&[200]);
    s.validate("execution.schema.json", "FillList", &fills);
    let matching: Vec<&Value> = fills["fills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|f| f["order_id"] == order_id.as_str())
        .collect();
    assert_eq!(matching.len(), 1, "{matching:?}");
    assert_eq!(matching[0]["ts_ms"].as_i64(), Some(monday_open));
}
