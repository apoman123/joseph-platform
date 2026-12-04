// SPDX-License-Identifier: AGPL-3.0-only
//! Permission, confirmation, error-mapping, cancellation and concurrency
//! behavior of tool calls, driven over raw JSON-RPC against a mock API.

mod support;

use joseph_market_mcp::{confirm::ConfirmationPolicy, gate::Grants};
use serde_json::{Value, json};
use std::{sync::atomic::Ordering, time::Duration};
use support::{
    SLOW_PATH, SLOW_TOOL, TOKEN, TRADE_TOOL, WRITE_TOOL, Wire, connect, inline_meta, mock, shared,
    tool_error,
};

/// Grants that allow writes but not trading.
const WRITE: Grants = Grants {
    write: true,
    trade: false,
};

/// Starts a server against `origin` with `grants` and `policy`, initializes
/// it with client `capabilities` and returns the client.
async fn session(
    origin: &str,
    grants: Grants,
    policy: ConfirmationPolicy,
    capabilities: Value,
) -> Wire {
    let mut wire = connect(shared(origin, grants, policy, 4, Duration::from_secs(5)));
    wire.initialize(capabilities).await;
    wire
}

/// Checks that missing grants refuse calls before any upstream request.
#[tokio::test]
async fn scopes_are_enforced_before_the_call() {
    let api = mock().await;
    let mut wire = session(
        &api.origin,
        Grants::default(),
        ConfirmationPolicy::Grant,
        json!({}),
    )
    .await;
    let denied = wire
        .tool(WRITE_TOOL, json!({"path": {"script_id": "s1"}}))
        .await;
    let error = tool_error(&denied);
    assert_eq!(error["kind"], "permission_denied");
    assert!(
        error["message"]
            .as_str()
            .expect("message")
            .contains("read-only")
    );

    let mut wire = session(&api.origin, WRITE, ConfirmationPolicy::Grant, json!({})).await;
    let denied = wire
        .tool(TRADE_TOOL, json!({"path": {"account_id": "a1"}}))
        .await;
    let error = tool_error(&denied);
    assert_eq!(error["kind"], "permission_denied");
    assert!(
        error["message"]
            .as_str()
            .expect("message")
            .contains("Trading permission")
    );
    assert_eq!(api.state.count(), 0, "no request may reach the API");
}

/// Checks that schema violations and unknown tools are reported distinctly.
#[tokio::test]
async fn invalid_params_are_reported() {
    let api = mock().await;
    let mut wire = session(
        &api.origin,
        Grants::default(),
        ConfirmationPolicy::PerCall,
        json!({}),
    )
    .await;
    let invalid = wire
        .tool("market_get_heatmap", json!({"query": {"limit": 0}}))
        .await;
    let error = tool_error(&invalid);
    assert_eq!(error["kind"], "invalid_params");
    assert_eq!(
        error["message"],
        "Invalid arguments at query.limit; use the published input schema."
    );
    let unknown = wire.tool("market_get_nothing", json!({})).await;
    assert_eq!(unknown["error"]["code"], -32602);
    assert_eq!(api.state.count(), 0);
}

/// Checks that a side-effecting call is refused when the client cannot
/// collect the user's confirmation.
#[tokio::test]
async fn confirmation_is_required_for_side_effects() {
    let api = mock().await;
    let mut wire = session(&api.origin, WRITE, ConfirmationPolicy::PerCall, json!({})).await;
    let refused = wire
        .tool(WRITE_TOOL, json!({"path": {"script_id": "s1"}}))
        .await;
    let error = tool_error(&refused);
    assert_eq!(error["kind"], "confirmation_required");
    assert_eq!(api.state.count(), 0);
    let read = wire.tool("market_get_venues", json!({})).await;
    assert_eq!(read["result"]["structuredContent"]["status"], 200);
}

/// Checks the legacy elicitation handshake: accepted calls are sent once,
/// declined calls are not sent.
#[tokio::test]
async fn elicitation_confirms_side_effects() {
    let api = mock().await;
    let mut wire = session(
        &api.origin,
        WRITE,
        ConfirmationPolicy::PerCall,
        json!({"elicitation": {}}),
    )
    .await;
    for (accept, expected_hits) in [(false, 0), (true, 1)] {
        let id = wire
            .request(
                "tools/call",
                json!({"name": WRITE_TOOL, "arguments": {"path": {"script_id": "s1"}}}),
            )
            .await;
        let ask = wire.next().await;
        assert_eq!(ask["method"], "elicitation/create");
        let message = ask["params"]["message"].as_str().expect("message");
        assert!(message.contains(WRITE_TOOL) && message.contains("DELETE /v1/scripts/{script_id}"));
        assert!(!message.contains(TOKEN));
        let answer = if accept {
            json!({"action": "accept", "content": {"confirm": true}})
        } else {
            json!({"action": "decline"})
        };
        wire.send(&json!({"jsonrpc": "2.0", "id": ask["id"], "result": answer}))
            .await;
        let response = wire.response(id).await;
        if accept {
            assert_eq!(
                response["result"]["structuredContent"],
                json!({"status": 204, "data": null})
            );
        } else {
            assert_eq!(tool_error(&response)["kind"], "confirmation_declined");
        }
        assert_eq!(api.state.hits_on("/v1/scripts/s1").len(), expected_hits);
    }
    let hit = &api.state.hits_on("/v1/scripts/s1")[0];
    assert_eq!(hit.method, "DELETE");
    assert_eq!(hit.authorization.as_deref(), Some("Bearer tenant-a-token"));
}

/// Checks the 2026-07-28 multi round-trip confirmation and that a
/// confirmation cannot be replayed or moved to other arguments.
#[tokio::test]
async fn input_required_confirms_side_effects() {
    let api = mock().await;
    let mut wire = connect(shared(
        &api.origin,
        WRITE,
        ConfirmationPolicy::PerCall,
        4,
        Duration::from_secs(5),
    ));
    let meta = inline_meta(json!({"elicitation": {}}));
    let arguments = json!({"path": {"script_id": "s2"}});
    let first = wire
        .call(
            "tools/call",
            json!({"_meta": meta, "name": WRITE_TOOL, "arguments": arguments}),
        )
        .await;
    let result = &first["result"];
    assert_eq!(result["resultType"], "input_required", "{first}");
    assert_eq!(
        result["inputRequests"]["confirm"]["method"],
        "elicitation/create"
    );
    let state = result["requestState"].as_str().expect("state").to_owned();
    assert_eq!(api.state.count(), 0);
    let accept = json!({"confirm": {"action": "accept", "content": {"confirm": true}}});
    let moved = wire
        .call(
            "tools/call",
            json!({"_meta": meta, "name": WRITE_TOOL, "arguments": {"path": {"script_id": "other"}},
                   "inputResponses": accept, "requestState": state}),
        )
        .await;
    assert_eq!(tool_error(&moved)["kind"], "confirmation_required");

    let first = wire
        .call(
            "tools/call",
            json!({"_meta": meta, "name": WRITE_TOOL, "arguments": arguments}),
        )
        .await;
    let state = first["result"]["requestState"]
        .as_str()
        .expect("state")
        .to_owned();
    let done = wire
        .call(
            "tools/call",
            json!({"_meta": meta, "name": WRITE_TOOL, "arguments": arguments,
                   "inputResponses": accept, "requestState": state}),
        )
        .await;
    assert_eq!(done["result"]["structuredContent"]["status"], 204, "{done}");
    let replay = wire
        .call(
            "tools/call",
            json!({"_meta": meta, "name": WRITE_TOOL, "arguments": arguments,
                   "inputResponses": accept, "requestState": state}),
        )
        .await;
    assert_eq!(tool_error(&replay)["kind"], "confirmation_required");
    assert_eq!(api.state.hits_on("/v1/scripts/s2").len(), 1);
}

/// Checks that the grant policy treats the launch permission as the
/// confirmation, like the Python server.
#[tokio::test]
async fn grant_policy_matches_python() {
    let api = mock().await;
    let mut wire = session(&api.origin, WRITE, ConfirmationPolicy::Grant, json!({})).await;
    let done = wire
        .tool(WRITE_TOOL, json!({"path": {"script_id": "s3"}}))
        .await;
    assert_eq!(done["result"]["structuredContent"]["status"], 204);
}

/// Checks the mapping of upstream 401, 429, timeouts and refused connections.
#[tokio::test]
async fn upstream_failures_are_mapped() {
    let api = mock().await;
    let mut wire = connect(shared(
        &api.origin,
        Grants::default(),
        ConfirmationPolicy::PerCall,
        4,
        Duration::from_millis(500),
    ));
    wire.initialize(json!({})).await;

    let error = tool_error(&wire.tool("market_get_heatmap_catalog", json!({})).await);
    assert_eq!(error["kind"], "permission_denied");
    assert_eq!(error["status"], 401);
    assert_eq!(error["code"], "UNAUTHENTICATED");
    assert!(!error.to_string().contains(TOKEN), "token leaked: {error}");

    let error = tool_error(&wire.tool("market_get_heatmap", json!({})).await);
    assert_eq!(error["kind"], "rate_limited");
    assert_eq!(error["retry_after_s"], 7);
    assert_eq!(error["retryable"], true);

    let error = tool_error(&wire.tool(SLOW_TOOL, json!({})).await);
    assert_eq!(error["kind"], "upstream_unavailable");
    assert_eq!(error["retryable"], true);
    assert!(
        error["message"]
            .as_str()
            .expect("message")
            .contains("timed out")
    );

    let mut down = connect(shared(
        "http://127.0.0.1:9",
        Grants::default(),
        ConfirmationPolicy::PerCall,
        4,
        Duration::from_secs(5),
    ));
    down.initialize(json!({})).await;
    let error = tool_error(&down.tool("market_get_venues", json!({})).await);
    assert_eq!(error["kind"], "upstream_unavailable");
}

/// Checks that `notifications/cancelled` aborts a long upstream request and
/// leaves the session usable.
#[tokio::test]
async fn cancellation_aborts_a_long_call() {
    let api = mock().await;
    let mut wire = connect(shared(
        &api.origin,
        Grants::default(),
        ConfirmationPolicy::PerCall,
        4,
        Duration::from_secs(60),
    ));
    wire.initialize(json!({})).await;
    let started = api.state.started.notified();
    let id = wire
        .request("tools/call", json!({"name": SLOW_TOOL, "arguments": {}}))
        .await;
    tokio::time::timeout(Duration::from_secs(10), started)
        .await
        .expect("slow request started");
    wire.send(
        &json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                      "params": {"requestId": id, "reason": "user stopped"}}),
    )
    .await;
    // The upstream timeout is 60 s and the mock answers after 30 s, so only
    // the cancellation can drop the request within this window.
    tokio::time::timeout(Duration::from_secs(5), async {
        while api.state.aborted.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("upstream request aborted by the cancellation");
    let read = wire.tool("market_get_venues", json!({})).await;
    assert_eq!(read["result"]["structuredContent"]["status"], 200);
}

/// Checks that upstream requests beyond the concurrency limit wait.
#[tokio::test]
async fn concurrency_is_bounded() {
    let api = mock().await;
    let mut wire = connect(shared(
        &api.origin,
        Grants::default(),
        ConfirmationPolicy::PerCall,
        1,
        Duration::from_secs(60),
    ));
    wire.initialize(json!({})).await;
    let started = api.state.started.notified();
    let first = wire
        .request("tools/call", json!({"name": SLOW_TOOL, "arguments": {}}))
        .await;
    tokio::time::timeout(Duration::from_secs(10), started)
        .await
        .expect("first request started");
    let second = wire
        .request("tools/call", json!({"name": SLOW_TOOL, "arguments": {}}))
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        api.state.hits_on(SLOW_PATH).len(),
        1,
        "second call must wait"
    );
    let started = api.state.started.notified();
    wire.send(
        &json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                      "params": {"requestId": first}}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(10), started)
        .await
        .expect("second request started after the first was cancelled");
    assert_eq!(api.state.hits_on(SLOW_PATH).len(), 2);
    wire.send(
        &json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                      "params": {"requestId": second}}),
    )
    .await;
}

/// Checks resources and prompts match the Python server's names.
#[tokio::test]
async fn resources_and_prompts_are_listed() {
    let api = mock().await;
    let mut wire = session(
        &api.origin,
        Grants::default(),
        ConfirmationPolicy::PerCall,
        json!({}),
    )
    .await;
    let resources = wire.call("resources/list", json!({})).await;
    let uris: Vec<&str> = resources["result"]["resources"]
        .as_array()
        .expect("resources")
        .iter()
        .map(|row| row["uri"].as_str().expect("uri"))
        .collect();
    assert_eq!(uris, ["joseph://capabilities", "joseph://scripts/sdk"]);
    let sdk = wire
        .call("resources/read", json!({"uri": "joseph://scripts/sdk"}))
        .await;
    assert!(
        sdk["result"]["contents"][0]["text"]
            .as_str()
            .expect("text")
            .contains("Filter.matches")
    );
    let prompt = wire
        .call(
            "prompts/get",
            json!({"name": "analyze_market", "arguments": {"instrument_id": "mock:spot:BTC"}}),
        )
        .await;
    let text = prompt["result"]["messages"][0]["content"]["text"]
        .as_str()
        .expect("text");
    assert!(text.contains("Do not place trades"));
}
