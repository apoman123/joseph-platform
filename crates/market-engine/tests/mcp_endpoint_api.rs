// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Exercises the `/mcp` protocol endpoint, the protected-resource
//! metadata and the browser-control WebSocket on the market origin, as
//! the Python service's `tests/integration/mcp` suite and the fullstack
//! `python-and-mcp.spec.ts` MCP test expect them: the 2026-07-28
//! stateless tool surface, the bearer refusals of ordinary and revoked
//! credentials, the per-connection write/trade gates and one browser
//! action driven through the terminal-sessions hub.

mod support;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthPolicy, StaticTokens},
    },
    app_with,
    demo::{self, DemoVenue},
    mcp::{
        connections::{Authority, SqlConnections},
        endpoint::{Endpoint, EndpointConfig, endpoint_router},
        sessions::Hub,
        verify::parse_dev_tokens,
    },
};
use joseph_market_store::SqlStore;
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::net::TcpListener;

/// The canonical resource URL of the tests.
const RESOURCE: &str = "http://localhost:8000/mcp";
/// The explicit signing key of the tests, at least 32 bytes.
const SIGNING_KEY: &str = "integration-key-0123456789abcdef0123456789abcdef";
/// The ordinary user token the engine and the hub accept.
const USER_TOKEN: &str = "upstream-token";
/// The browser origin the tests connect the control WebSocket from.
const BROWSER_ORIGIN: &str = "http://localhost:3000";
/// The 2026-07-28 protocol revision the fullstack test negotiates.
const PROTOCOL: &str = "2026-07-28";
/// The terminal action tool of the bundled contract.
const ACTIONS_TOOL: &str = "market_post_terminal_sessions_session_id_actions";

/// Counter that keeps the SQLite file names of parallel tests unique.
static FILES: AtomicU64 = AtomicU64::new(0);

/// The running endpoint under test.
struct Harness {
    base: String,
    hub: Arc<Hub>,
    db: PathBuf,
}

/// Serves the engine with the MCP endpoint mounted on its own origin; the
/// listener is bound before the app so the endpoint's loopback market
/// origin is known, exactly the composition root's order.
async fn start() -> Harness {
    let path = std::env::temp_dir().join(format!(
        "joseph-mcp-endpoint-{}-{}.db",
        std::process::id(),
        FILES.fetch_add(1, Ordering::SeqCst)
    ));
    // Three slashes keep the absolute temp path absolute under the
    // store's SQLAlchemy URL semantics on every platform.
    let url = format!(
        "sqlite:///{}",
        path.display().to_string().replace('\\', "/")
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let store = SqlStore::connect(&url).await.unwrap();
    store.migrate().await.unwrap();
    let connections = Arc::new(SqlConnections::connect(&url).await.unwrap());
    let authority = Arc::new(
        Authority::new(connections.clone(), RESOURCE, Some(SIGNING_KEY))
            .await
            .unwrap(),
    );
    let hub = Arc::new(Hub::new());
    // The engine's own authenticator must know the dev token triple the
    // endpoint resolves upstream calls with (token:tenant:user).
    let auth = Arc::new(StaticTokens::parse(&format!("{USER_TOKEN}:t1:u1")).unwrap());
    let endpoint = Endpoint::new(EndpointConfig {
        store: connections,
        resource: RESOURCE.to_owned(),
        signing_key: Some(SIGNING_KEY.to_owned()),
        dev_tokens: parse_dev_tokens(&format!("{USER_TOKEN}:t1:u1")).unwrap(),
        market_origin: format!("http://{addr}"),
        execution_origin: "http://127.0.0.1:9".to_owned(),
        timeout: Duration::from_secs(45),
        cors_origins: vec![BROWSER_ORIGIN.to_owned()],
        allowed_hosts: Vec::new(),
        max_concurrent_calls: 8,
        terminal_sessions: Some(hub.clone()),
        authenticator: Some(auth.clone()),
    })
    .await
    .unwrap();
    let clock = support::TestClock::at(support::NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: auth,
            required: false,
        },
        mcp_connections: Some(authority),
        terminal_sessions: Some(hub.clone()),
        ..V1Options::default()
    };
    let market = Market::new(venue, clock.clone());
    let (app, _) = app_with(market, clock, PathBuf::new(), true, options);
    let app = app.merge(endpoint_router(endpoint));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Harness {
        base: format!("http://{addr}"),
        hub,
        db: path,
    }
}

/// Removes the temporary database and its sidecar files.
impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.db);
        let _ = std::fs::remove_file(format!("{}-wal", self.db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", self.db.display()));
    }
}

/// Returns the per-request `_meta` of the 2026-07-28 protocol.
fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": PROTOCOL,
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

/// Sends one JSON-RPC request to `/mcp` with the e2e's headers.
async fn rpc(
    client: &Client,
    base: &str,
    token: &str,
    method: &str,
    params: Value,
    id: i64,
) -> reqwest::Response {
    let mut builder = client
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json, text/event-stream")
        .header("Mcp-Protocol-Version", PROTOCOL)
        .header("Mcp-Method", method);
    if method == "tools/call" {
        // rmcp routes the tool call by the Mcp-Name header; the e2e client
        // sends it exactly this way.
        builder = builder.header("Mcp-Name", params["name"].as_str().unwrap_or_default());
    }
    builder
        .json(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
        .send()
        .await
        .unwrap()
}

/// Issues one MCP connection of the test user; `write` enables mutations.
async fn issue_token(client: &Client, harness: &Harness, write: bool, trade: bool) -> String {
    let response = client
        .post(format!("{}/v1/mcp/connections", harness.base))
        .header("Authorization", format!("Bearer {USER_TOKEN}"))
        .json(&json!({"name": "endpoint-test", "write": write, "trade": trade}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    response.json::<Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Lists the tools of one MCP connection.
async fn tools(client: &Client, harness: &Harness, token: &str) -> Vec<String> {
    let response = rpc(
        client,
        &harness.base,
        token,
        "tools/list",
        json!({"_meta": meta()}),
        1,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    body["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect()
}

/// Calls one terminal action tool and returns the tool result body.
async fn call_action(
    client: &Client,
    harness: &Harness,
    token: &str,
    session_id: &str,
    body: Value,
) -> Value {
    let response = rpc(
        client,
        &harness.base,
        token,
        "tools/call",
        json!({
            "_meta": meta(),
            "name": ACTIONS_TOOL,
            "arguments": {"path": {"session_id": session_id}, "body": body},
        }),
        2,
    )
    .await;
    let status = response.status();
    if status != StatusCode::OK {
        let text = response.text().await.unwrap_or_default();
        panic!("tools/call rejected: {status} {text}");
    }
    let body: Value = response.json().await.unwrap();
    body["result"].clone()
}

/// Builds a WebSocket upgrade request carrying the full handshake headers:
/// tungstenite generates them only for URI-based connections, so a manual
/// request with a custom `Origin` must add them itself.
fn ws_request(uri: String, origin: &str) -> tokio_tungstenite::tungstenite::http::Request<()> {
    let host = uri
        .strip_prefix("ws://")
        .unwrap_or(&uri)
        .split('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    tokio_tungstenite::tungstenite::http::Request::builder()
        .uri(uri)
        .header("Host", host)
        .header("Origin", origin)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header(
            "Sec-WebSocket-Key",
            base64::engine::general_purpose::STANDARD.encode([7u8; 16]),
        )
        .body(())
        .unwrap()
}

/// Connects the fake browser of the test user and answers its first
/// connected frame with the session id.
async fn connect_browser(base: &str) -> (BrowserSocket, String) {
    let uri = base.replacen("http://", "ws://", 1);
    let request = ws_request(format!("{uri}/v1/terminal/control"), BROWSER_ORIGIN);
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    use tokio_tungstenite::tungstenite::Message;
    socket
        .send(Message::Text(
            json!({"token": USER_TOKEN}).to_string().into(),
        ))
        .await
        .unwrap();
    let connected = next_frame(&mut socket).await;
    let Message::Text(text) = connected else {
        panic!("expected the connected frame, got {connected:?}");
    };
    let frame: Value = serde_json::from_str(text.as_str()).unwrap();
    assert_eq!(frame["type"], "connected");
    let session_id = frame["session_id"].as_str().unwrap().to_owned();
    (socket, session_id)
}

/// The fake browser's WebSocket stream.
type BrowserSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Returns the next frame of a browser socket, failing the test on a
/// transport error or a clean close.
async fn next_frame(socket: &mut BrowserSocket) -> tokio_tungstenite::tungstenite::Message {
    match socket.next().await {
        Some(Ok(message)) => message,
        Some(Err(error)) => panic!("browser transport failed: {error}"),
        None => panic!("the browser connection closed unexpectedly"),
    }
}

/// The tool surface is the market contract without the connection
/// credentials, as the fullstack test asserts.
#[tokio::test]
async fn tools_list_serves_the_market_surface() {
    let harness = start().await;
    let client = Client::new();
    let token = issue_token(&client, &harness, true, false).await;
    let tools = tools(&client, &harness, &token).await;
    assert!(tools.contains(&"market_get_scripts".to_owned()));
    assert!(tools.contains(&ACTIONS_TOOL.to_owned()));
    assert!(!tools.iter().any(|name| name.contains("connections")));
}

/// An ordinary initialize answers the Python server identity.
#[tokio::test]
async fn initialize_negotiates_the_server_identity() {
    let harness = start().await;
    let client = Client::new();
    let token = issue_token(&client, &harness, false, false).await;
    let response = client
        .post(format!("{}/mcp", harness.base))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json, text/event-stream")
        .header("Mcp-Protocol-Version", "2025-11-25")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "endpoint-test", "version": "0"},
            },
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["result"]["serverInfo"]["name"], "joseph-platform");
    assert!(body["result"]["capabilities"]["tools"].is_object());
}

/// Ordinary, malformed and tampered credentials are refused with the
/// Python SDK's 401 shape.
#[tokio::test]
async fn refuses_non_mcp_credentials() {
    let harness = start().await;
    let client = Client::new();
    let token = issue_token(&client, &harness, true, false).await;
    for (label, token) in [
        ("ordinary user token", USER_TOKEN.to_owned()),
        ("garbage", "not-a-jwt".to_owned()),
        (
            "tampered signature",
            format!("{}.{}", &token[..token.len() - 4], "AAAA"),
        ),
    ] {
        let response = client
            .post(format!("{}/mcp", harness.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/json, text/event-stream")
            .header("Mcp-Protocol-Version", PROTOCOL)
            .header("Mcp-Method", "tools/list")
            .json(&json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/list",
                "params": {"_meta": meta()},
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{label}");
        let has_www_authenticate = response.headers().contains_key("www-authenticate");
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["error"], "invalid_token", "{label}");
        assert!(has_www_authenticate, "{label}");
    }
    // No credentials at all.
    let response = client
        .post(format!("{}/mcp", harness.base))
        .header("Accept", "application/json, text/event-stream")
        .header("Mcp-Protocol-Version", PROTOCOL)
        .header("Mcp-Method", "tools/list")
        .json(&json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/list",
            "params": {"_meta": meta()},
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// A revoked grant stops working on the very next request.
#[tokio::test]
async fn revoked_grants_are_refused() {
    let harness = start().await;
    let client = Client::new();
    let response = client
        .post(format!("{}/v1/mcp/connections", harness.base))
        .header("Authorization", format!("Bearer {USER_TOKEN}"))
        .json(&json!({"name": "revoked-test", "write": true}))
        .send()
        .await
        .unwrap();
    let grant: Value = response.json().await.unwrap();
    let token = grant["token"].as_str().unwrap();
    assert!(!tools(&client, &harness, token).await.is_empty());
    let connection_id = grant["connection_id"].as_str().unwrap();
    let revoked = client
        .delete(format!(
            "{}/v1/mcp/connections/{connection_id}",
            harness.base
        ))
        .header("Authorization", format!("Bearer {USER_TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    let response = rpc(
        &client,
        &harness.base,
        token,
        "tools/list",
        json!({"_meta": meta()}),
        1,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

/// The protected-resource metadata is public, RFC 9728 shaped and carries
/// no `authorization_servers`, as the fullstack test asserts.
#[tokio::test]
async fn well_known_metadata_matches_python() {
    let harness = start().await;
    let client = Client::new();
    let response = client
        .get(format!(
            "{}/.well-known/oauth-protected-resource/mcp",
            harness.base
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["resource"], RESOURCE);
    assert_eq!(body["scopes_supported"], json!(["read", "write", "trade"]));
    assert_eq!(body["bearer_methods_supported"], json!(["header"]));
    assert_eq!(body["resource_name"], "Joseph MCP (manual bearer grants)");
    assert!(body.get("authorization_servers").is_none());
}

/// One browser action reaches the registered control WebSocket and its
/// completion comes back as a successful tool result, the fullstack
/// theme flow through the real endpoint.
#[tokio::test(flavor = "multi_thread")]
async fn browser_control_actions_reach_the_session() {
    let harness = start().await;
    let client = Client::new();
    let token = issue_token(&client, &harness, true, false).await;
    let (mut socket, session_id) = connect_browser(&harness.base).await;
    // The session lists for its owner over the ordinary API.
    let sessions = client
        .get(format!("{}/v1/terminal/sessions", harness.base))
        .header("Authorization", format!("Bearer {USER_TOKEN}"))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(sessions["sessions"][0]["session_id"], session_id);
    // Answer the action frame from the browser side while the tool call
    // waits for the acknowledgment.
    let responder = tokio::spawn(async move {
        use tokio_tungstenite::tungstenite::Message;
        let result = match next_frame(&mut socket).await {
            Message::Text(text) => {
                let frame: Value = serde_json::from_str(text.as_str()).unwrap();
                assert_eq!(frame["type"], "action");
                assert_eq!(frame["operation"], "theme");
                json!({
                    "type": "result",
                    "request_id": frame["request_id"],
                    "ok": true,
                    "result": {"theme": "light"},
                })
                .to_string()
            }
            other => panic!("expected an action frame, got {other:?}"),
        };
        // The frame must actually reach the engine: returning without
        // sending drops the socket and the hub reads that as a
        // disconnected browser.
        socket.send(Message::text(result.clone())).await.unwrap();
        result
    });
    let result = call_action(
        &client,
        &harness,
        &token,
        &session_id,
        json!({"operation": "theme", "arguments": {"theme": "light"}}),
    )
    .await;
    assert_ne!(
        result.get("isError"),
        Some(&json!(true)),
        "tool result: {result}"
    );
    assert_eq!(result["structuredContent"]["status"], 200);
    let answer: Value = serde_json::from_str(&responder.await.unwrap()).unwrap();
    assert_eq!(answer["ok"], true);
}

/// The per-connection write and trade gates refuse without a browser, as
/// the Python protocol tests assert.
#[tokio::test]
async fn gate_denials_stay_tool_errors() {
    let harness = start().await;
    let client = Client::new();
    let session_id = "00000000000000000000000000000000";
    // A read-only connection cannot mutate.
    let reader = issue_token(&client, &harness, false, false).await;
    let result = call_action(
        &client,
        &harness,
        &reader,
        session_id,
        json!({"operation": "theme", "arguments": {"theme": "light"}}),
    )
    .await;
    assert_eq!(result["isError"], true);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("read-only"), "{text}");
    // A write-only connection cannot trade.
    let writer = issue_token(&client, &harness, true, false).await;
    let result = call_action(
        &client,
        &harness,
        &writer,
        session_id,
        json!({
            "operation": "command",
            "command_id": "trading.submit",
            "arguments": {},
        }),
    )
    .await;
    assert_eq!(result["isError"], true);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Trading permission"), "{text}");
    // Replay trades stay paper-only without trade permission.
    let result = call_action(
        &client,
        &harness,
        &writer,
        session_id,
        json!({"operation": "replay_trade", "arguments": {}}),
    )
    .await;
    assert_eq!(result["isError"], true);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("replay trades"), "{text}");
}

/// The control WebSocket refuses foreign origins and unauthenticated
/// first frames with the Python 1008 policy close.
#[tokio::test]
async fn control_connection_guards() {
    let harness = start().await;
    // A foreign origin never upgrades.
    let request = ws_request(
        format!(
            "{}/v1/terminal/control",
            harness.base.replacen("http://", "ws://", 1)
        ),
        "http://evil.example",
    );
    let refused = tokio_tungstenite::connect_async(request).await;
    match refused {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(response.status().as_u16(), 403);
        }
        Err(error) => panic!("unexpected handshake error {error}"),
        Ok(_) => panic!("a foreign origin must never upgrade"),
    }
    // A valid origin with a wrong token closes with the policy code.
    let request = ws_request(
        format!(
            "{}/v1/terminal/control",
            harness.base.replacen("http://", "ws://", 1)
        ),
        BROWSER_ORIGIN,
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};
    socket
        .send(Message::Text(json!({"token": "wrong"}).to_string().into()))
        .await
        .unwrap();
    let closed = next_frame(&mut socket).await;
    match closed {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Policy),
        other => panic!("expected the policy close, got {other:?}"),
    }
    // A non-object first frame closes the same way.
    let request = ws_request(
        format!(
            "{}/v1/terminal/control",
            harness.base.replacen("http://", "ws://", 1)
        ),
        BROWSER_ORIGIN,
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::Text("[]".to_owned().into()))
        .await
        .unwrap();
    let closed = next_frame(&mut socket).await;
    match closed {
        Message::Close(Some(frame)) => assert_eq!(frame.code, CloseCode::Policy),
        other => panic!("expected the policy close, got {other:?}"),
    }
    // The hub stays empty: no session survived the refusals.
    let listing = harness
        .hub
        .listing(&joseph_market_engine::api::auth::Principal {
            tenant_id: "t1".into(),
            user_id: "u1".into(),
            scopes: Default::default(),
        });
    assert!(listing.sessions.is_empty());
}
