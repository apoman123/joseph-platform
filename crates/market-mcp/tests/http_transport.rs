// SPDX-License-Identifier: MIT
//! Streamable HTTP transport: connection-grant authentication, session
//! binding, reconnects, Host validation and stateless 2026-07-28 requests.

mod support;

use joseph_market_mcp::{
    confirm::ConfirmationPolicy,
    gate::Grants,
    grants::GrantVerifier,
    http::{HttpOptions, router},
};
use joseph_market_store::ConnectionStore;
use reqwest::{Client, StatusCode, header::HeaderMap};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use support::{
    GRANT_KEY, GRANT_RESOURCE, TOKEN, WRITE_TOOL, grant_jwt, grant_store, inline_meta, mock, now,
    shared, sign_jwt, tool_error, verifier,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// Connection id of the first tenant's grant.
const CONNECTION: &str = "11111111-2222-4333-8444-555555555555";
/// Connection id of the second tenant's grant.
const OTHER_CONNECTION: &str = "22222222-3333-4444-5555-666666666666";

/// Returns the bearer of the first tenant's live read+write grant.
fn credential() -> String {
    grant_jwt(CONNECTION, "t1", "u1", &["read", "write"], now() + 3600)
}

/// Returns the bearer of the second tenant's live read-only grant.
fn other_credential() -> String {
    grant_jwt(OTHER_CONNECTION, "t2", "u2", &["read"], now() + 3600)
}

/// Starts the HTTP transport on a loopback port against `origin` with the
/// `launch_grants` operator choices and the `grants` verifier; returns its
/// `/mcp` URL.
async fn serve(origin: &str, launch_grants: Grants, grants: Arc<GrantVerifier>) -> String {
    serve_with(origin, ConfirmationPolicy::PerCall, launch_grants, grants).await
}

/// Starts the HTTP transport with an explicit confirmation `policy`.
async fn serve_with(
    origin: &str,
    confirmation: ConfirmationPolicy,
    launch_grants: Grants,
    grants: Arc<GrantVerifier>,
) -> String {
    let app = router(
        shared(
            origin,
            launch_grants,
            confirmation,
            4,
            Duration::from_secs(5),
        ),
        &HttpOptions::default(),
        grants,
        CancellationToken::new(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}/mcp", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    url
}

/// Starts the transport over the default two-grant fixture store: a live
/// read+write grant for the first tenant and a live read-only grant for
/// the second.
async fn serve_default(origin: &str, launch_grants: Grants) -> String {
    let store = support::grant_store(&[
        (CONNECTION, "t1", "u1", "read write", now() + 3600),
        (OTHER_CONNECTION, "t2", "u2", "read", now() + 3600),
    ])
    .await;
    let grants = verifier(store).await;
    serve(origin, launch_grants, grants).await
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

/// The `initialize` request of the legacy session protocol.
fn initialize() -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"}}})
}

/// Checks grant enforcement, session binding to the opening credential
/// and session reuse across new connections.
#[tokio::test]
async fn sessions_are_bound_to_their_credential() {
    let api = mock().await;
    let url = serve_default(&api.origin, Grants::default()).await;
    let credential = credential();

    let (status, headers, _) = post(&url, None, &[], &initialize()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.contains_key("www-authenticate"));

    let (status, headers, message) = post(&url, Some(&credential), &[], &initialize()).await;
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
        Some(&credential),
        &session_headers,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                      "params": {"name": "market_get_venues", "arguments": {}}});
    let (status, _, message) = post(&url, Some(&credential), &session_headers, &call).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        message.expect("tool result")["result"]["structuredContent"]["status"],
        200
    );
    // The upstream call carries the grant's resolved user token, never
    // the raw MCP bearer.
    assert_eq!(
        api.state.hits_on("/v1/venues")[0].authorization.as_deref(),
        Some("Bearer tenant-a-token")
    );

    let (status, _, _) = post(&url, Some(&other_credential()), &session_headers, &call).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = post(
        &url,
        Some(&credential),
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

/// Checks that stateless 2026-07-28 requests use their own grant.
#[tokio::test]
async fn stateless_requests_use_their_own_token() {
    let api = mock().await;
    let url = serve_default(&api.origin, Grants::default()).await;
    let call = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
        "_meta": inline_meta(json!({})), "name": "market_get_venues", "arguments": {}}});
    let headers = [
        ("mcp-protocol-version", "2026-07-28"),
        ("mcp-method", "tools/call"),
        ("mcp-name", "market_get_venues"),
    ];
    let (status, _, message) = post(&url, Some(&other_credential()), &headers, &call).await;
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

/// Refuses every credential that is not a verified, live, audience-bound
/// grant — an ordinary Market API token included — with the Python SDK's
/// bearer refusal, and sends nothing upstream.
#[tokio::test]
async fn only_verified_grants_are_accepted() {
    let api = mock().await;
    let store = grant_store(&[(CONNECTION, "t1", "u1", "read write", now() + 3600)]).await;
    let url = serve(
        &api.origin,
        Grants::default(),
        verifier(store.clone()).await,
    )
    .await;
    let credential = credential();
    let wrong_key = sign_jwt(
        "wrong-key-0123456789abcdef0123456789abcdef",
        GRANT_RESOURCE,
        CONNECTION,
        "t1",
        "u1",
        &["read", "write"],
        now() + 3600,
    );
    let expired = grant_jwt(CONNECTION, "t1", "u1", &["read", "write"], now() - 1);
    let foreign_audience = sign_jwt(
        GRANT_KEY,
        "http://evil/other",
        CONNECTION,
        "t1",
        "u1",
        &["read", "write"],
        now() + 3600,
    );
    let scope_mismatch = grant_jwt(CONNECTION, "t1", "u1", &["read"], now() + 3600);
    let unknown_connection = grant_jwt(
        "99999999-4444-4444-8444-444444444444",
        "t1",
        "u1",
        &["read", "write"],
        now() + 3600,
    );
    let foreign_row = grant_jwt(CONNECTION, "t2", "u2", &["read", "write"], now() + 3600);
    for token in [
        // An ordinary Market API token is not a resource-bound JWT.
        TOKEN.to_owned(),
        wrong_key,
        expired,
        foreign_audience,
        scope_mismatch,
        unknown_connection,
        foreign_row,
    ] {
        let (status, headers, body) = post(&url, Some(&token), &[], &initialize()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "refused: {token}");
        assert_eq!(
            body,
            Some(json!({
                "error": "invalid_token",
                "error_description": "Authentication required"
            })),
            "{token}"
        );
        let www_authenticate = headers["www-authenticate"].to_str().expect("header");
        assert!(
            www_authenticate
                .contains("resource_metadata=\"http://localhost:8000/.well-known/oauth-protected-resource/mcp\""),
            "{www_authenticate}"
        );
    }
    // A revoked grant: the stored row refuses it from here on.
    store.revoke("t1", "u1", CONNECTION).await.unwrap();
    let (status, _, _) = post(&url, Some(&credential), &[], &initialize()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // An owner that left the configured identities: resolution fails.
    let live = grant_store(&[(CONNECTION, "t1", "u1", "read write", now() + 3600)]).await;
    let no_owner = Arc::new(
        GrantVerifier::new(live, GRANT_RESOURCE, Some(GRANT_KEY), Vec::new())
            .await
            .expect("verifier"),
    );
    let url = serve(&api.origin, Grants::default(), no_owner).await;
    let (status, _, _) = post(&url, Some(&credential), &[], &initialize()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(api.state.count(), 0, "no request may reach the API");
}

/// Refuses a verified grant that carries no `read` scope.
#[tokio::test]
async fn grants_without_read_are_refused() {
    let api = mock().await;
    let store = grant_store(&[(CONNECTION, "t1", "u1", "write trade", now() + 3600)]).await;
    let url = serve(&api.origin, Grants::default(), verifier(store).await).await;
    let grant = grant_jwt(CONNECTION, "t1", "u1", &["write", "trade"], now() + 3600);
    let (status, _, body) = post(&url, Some(&grant), &[], &initialize()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        Some(json!({
            "error": "insufficient_scope",
            "error_description": "Required scope: read"
        }))
    );
}

/// Checks that the write/trade grants come from the connection's scopes,
/// not the operator's launch flags: launch flags never leak into the HTTP
/// transport, and a grant's scopes are enough on their own.
#[tokio::test]
async fn the_grant_scopes_gate_the_calls() {
    let api = mock().await;
    let launch = Grants {
        write: true,
        trade: true,
    };
    let read_only = grant_store(&[(CONNECTION, "t1", "u1", "read", now() + 3600)]).await;
    let url = serve(&api.origin, launch, verifier(read_only).await).await;
    let call = json!({"jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": {
        "_meta": inline_meta(json!({})), "name": WRITE_TOOL,
        "arguments": {"path": {"script_id": "s1"}}}});
    let headers = [
        ("mcp-protocol-version", "2026-07-28"),
        ("mcp-method", "tools/call"),
        ("mcp-name", WRITE_TOOL),
    ];
    let readonly = grant_jwt(CONNECTION, "t1", "u1", &["read"], now() + 3600);
    let (status, _, message) = post(&url, Some(&readonly), &headers, &call).await;
    assert_eq!(status, StatusCode::OK);
    let error = tool_error(&message.expect("tool result"));
    assert_eq!(error["kind"], "permission_denied");
    assert_eq!(api.state.count(), 0, "no request may reach the API");

    // The same call passes when the grant itself carries the write scope:
    // the connection's write choice is the confirmation (the Python
    // server's rule), so the launch flags never gate the call.
    let writer = grant_store(&[(CONNECTION, "t1", "u1", "read write", now() + 3600)]).await;
    let url = serve_with(
        &api.origin,
        ConfirmationPolicy::Grant,
        Grants::default(),
        verifier(writer).await,
    )
    .await;
    let write_grant = grant_jwt(CONNECTION, "t1", "u1", &["read", "write"], now() + 3600);
    let (status, _, message) = post(&url, Some(&write_grant), &headers, &call).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        message.expect("tool result")["result"]["structuredContent"]["status"],
        204
    );
    assert_eq!(
        api.state.hits_on("/v1/scripts/s1")[0]
            .authorization
            .as_deref(),
        Some("Bearer tenant-a-token")
    );
}

/// Serves the public protected-resource metadata the refusals reference.
#[tokio::test]
async fn the_metadata_endpoint_is_public() {
    let api = mock().await;
    let url = serve_default(&api.origin, Grants::default()).await;
    let base = url.strip_suffix("/mcp").expect("endpoint URL");
    let client = Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .expect("client");
    let response = client
        .get(format!("{base}/.well-known/oauth-protected-resource/mcp"))
        .send()
        .await
        .expect("send");
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.expect("metadata");
    assert_eq!(
        body,
        json!({
            "resource": GRANT_RESOURCE,
            "scopes_supported": ["read", "write", "trade"],
            "bearer_methods_supported": ["header"],
            "resource_name": "Joseph MCP (manual bearer grants)"
        })
    );
    assert_eq!(api.state.count(), 0);
}

/// Checks that a foreign Host header is refused (DNS rebinding protection).
#[tokio::test]
async fn foreign_hosts_are_refused() {
    let api = mock().await;
    let url = serve_default(&api.origin, Grants::default()).await;
    let credential = credential();
    let (status, _, _) = post(
        &url,
        Some(&credential),
        &[("host", "evil.example")],
        &initialize(),
    )
    .await;
    assert!(status.is_client_error(), "{status}");
    let (status, _, _) = post(
        &url,
        Some(&credential),
        &[("origin", "http://evil.example")],
        &initialize(),
    )
    .await;
    assert!(status.is_client_error(), "{status}");
}
