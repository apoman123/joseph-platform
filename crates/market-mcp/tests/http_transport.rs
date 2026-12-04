// SPDX-License-Identifier: AGPL-3.0-only
//! Streamable HTTP transport: bearer authentication, session binding,
//! reconnects, Host validation and stateless 2026-07-28 requests.

mod support;

use joseph_market_mcp::{
    confirm::ConfirmationPolicy,
    gate::Grants,
    http::{HttpOptions, router},
};
use reqwest::{Client, StatusCode, header::HeaderMap};
use serde_json::{Value, json};
use std::time::Duration;
use support::{TOKEN, inline_meta, mock, shared};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// A second tenant's token.
const OTHER: &str = "tenant-b-token";

/// Starts the HTTP transport on a loopback port against `origin` and
/// returns its `/mcp` URL.
async fn serve(origin: &str) -> String {
    let app = router(
        shared(
            origin,
            Grants::default(),
            ConfirmationPolicy::PerCall,
            4,
            Duration::from_secs(5),
        ),
        &HttpOptions::default(),
        CancellationToken::new(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}/mcp", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    url
}

/// Posts JSON-RPC `body` to `url` with bearer `token` and extra `headers`
/// on a fresh connection; returns the status, headers and the JSON-RPC
/// message from a JSON or SSE body.
async fn post(
    url: &str,
    token: Option<&str>,
    headers: &[(&str, &str)],
    body: &Value,
) -> (StatusCode, HeaderMap, Option<Value>) {
    let client = Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .expect("client");
    let mut request = client
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .json(body);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = request.send().await.expect("send");
    let status = response.status();
    let response_headers = response.headers().clone();
    let text = response.text().await.expect("body");
    let message = serde_json::from_str(&text).ok().or_else(|| {
        text.lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
            .find(|message| message.get("id").is_some())
    });
    (status, response_headers, message)
}

/// Checks bearer enforcement, session binding to the opening credential and
/// session reuse across new connections.
#[tokio::test]
async fn sessions_are_bound_to_their_credential() {
    let api = mock().await;
    let url = serve(&api.origin).await;
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"}}});

    let (status, headers, _) = post(&url, None, &[], &initialize).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.contains_key("www-authenticate"));

    let (status, headers, message) = post(&url, Some(TOKEN), &[], &initialize).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        message.expect("initialize result")["result"]["serverInfo"]["name"],
        "joseph-platform"
    );
    let session = headers["mcp-session-id"]
        .to_str()
        .expect("session")
        .to_owned();
    let session_headers = [
        ("mcp-session-id", session.as_str()),
        ("mcp-protocol-version", "2025-11-25"),
    ];
    let (status, _, _) = post(
        &url,
        Some(TOKEN),
        &session_headers,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                      "params": {"name": "market_get_venues", "arguments": {}}});
    let (status, _, message) = post(&url, Some(TOKEN), &session_headers, &call).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        message.expect("tool result")["result"]["structuredContent"]["status"],
        200
    );
    assert_eq!(
        api.state.hits_on("/v1/venues")[0].authorization.as_deref(),
        Some("Bearer tenant-a-token")
    );

    let (status, _, _) = post(&url, Some(OTHER), &session_headers, &call).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = post(
        &url,
        Some(TOKEN),
        &[
            ("mcp-session-id", "unknown"),
            ("mcp-protocol-version", "2025-11-25"),
        ],
        &call,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(api.state.hits_on("/v1/venues").len(), 1);
}

/// Checks that stateless 2026-07-28 requests use their own bearer token.
#[tokio::test]
async fn stateless_requests_use_their_own_token() {
    let api = mock().await;
    let url = serve(&api.origin).await;
    let call = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
        "_meta": inline_meta(json!({})), "name": "market_get_venues", "arguments": {}}});
    let headers = [
        ("mcp-protocol-version", "2026-07-28"),
        ("mcp-method", "tools/call"),
        ("mcp-name", "market_get_venues"),
    ];
    let (status, _, message) = post(&url, Some(OTHER), &headers, &call).await;
    assert_eq!(status, StatusCode::OK);
    let message = message.expect("tool result");
    assert_eq!(
        message["result"]["structuredContent"]["status"], 200,
        "{message}"
    );
    assert_eq!(
        api.state.hits_on("/v1/venues")[0].authorization.as_deref(),
        Some("Bearer tenant-b-token")
    );
}

/// Checks that a foreign Host header is refused (DNS rebinding protection).
#[tokio::test]
async fn foreign_hosts_are_refused() {
    let api = mock().await;
    let url = serve(&api.origin).await;
    let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"}}});
    let (status, _, _) = post(&url, Some(TOKEN), &[("host", "evil.example")], &initialize).await;
    assert!(status.is_client_error(), "{status}");
    let (status, _, _) = post(
        &url,
        Some(TOKEN),
        &[("origin", "http://evil.example")],
        &initialize,
    )
    .await;
    assert!(status.is_client_error(), "{status}");
}
