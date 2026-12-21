// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Exercises the terminal browser-control session routes end to end: the
//! owned listing, the state snapshot, the bounded action dispatch with
//! its capacity, scope, timeout and disconnect answers, against the
//! Python service's messages and status codes. Sessions are ephemeral
//! in-process state, so the tests register them through the hub exactly
//! like the browser connection would.

mod support;

use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthError, AuthPolicy, Authenticator, Principal, StaticTokens},
    },
    app_with,
    demo::{self, DemoVenue},
    mcp::sessions::{Hub, Session},
};
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use support::serve;

/// The hub identity of the `alpha` token.
fn owner() -> Principal {
    Principal {
        tenant_id: "t1".into(),
        user_id: "u1".into(),
        scopes: ["market:read", "strategy:read", "strategy:write"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
    }
}

/// Serves the terminal routes over the DEMO venue with `hub`, or without
/// one when `None`; returns the base URL.
async fn start(hub: Option<Arc<Hub>>, authenticator: Arc<dyn Authenticator>) -> String {
    let clock = support::TestClock::at(support::NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator,
            required: false,
        },
        terminal_sessions: hub,
        ..V1Options::default()
    };
    let market = Market::new(venue, clock.clone());
    let (app, _) = app_with(market, clock, PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    format!("http://{addr}")
}

/// Registers a session and returns it with its frame channel, as the
/// browser connection would.
fn register(hub: &Hub) -> (Arc<Session>, tokio::sync::mpsc::UnboundedReceiver<Value>) {
    let registration = hub.register(&owner()).unwrap();
    (registration.session, registration.frames)
}

/// Sends a request with the `alpha` identity.
fn request(
    client: &Client,
    base: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> reqwest::RequestBuilder {
    let mut request = client
        .request(method, format!("{base}{path}"))
        .bearer_auth("alpha");
    if let Some(body) = body {
        request = request.json(&body);
    }
    request
}

/// Anonymous calls are 401 contract errors, and the routes answer
/// UNSUPPORTED without a hub.
#[tokio::test]
async fn anonymous_calls_are_unauthenticated() {
    let hub = Arc::new(Hub::new());
    let base = start(
        Some(hub),
        Arc::new(StaticTokens::parse("alpha:t1:u1").unwrap()),
    )
    .await;
    let client = Client::new();
    let response = client
        .get(format!("{base}/v1/terminal/sessions"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "UNAUTHENTICATED");
    assert_eq!(body["message"], "Sign in to use this endpoint.");
    support::without_trace(body);
    // Without a hub the routes are UNSUPPORTED.
    let bare = start(None, Arc::new(StaticTokens::parse("alpha:t1:u1").unwrap())).await;
    let response = client
        .get(format!("{bare}/v1/terminal/sessions"))
        .bearer_auth("alpha")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "UNSUPPORTED");
    assert_eq!(
        body["message"],
        "terminal browser control is not configured"
    );
}

/// Lists, reads state and drives one action end to end.
#[tokio::test]
async fn sessions_round_trip_over_http() {
    let hub = Arc::new(Hub::new());
    let base = start(
        Some(hub.clone()),
        Arc::new(StaticTokens::parse("alpha:t1:u1,beta:t2:u2").unwrap()),
    )
    .await;
    let client = Client::new();
    // The empty listing is the Python body shape.
    let response = request(&client, &base, Method::GET, "/v1/terminal/sessions", None)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), r#"{"sessions":[]}"#);
    // A registered browser shows up in connection order.
    let (session, mut frames) = register(&hub);
    let session_id = session.session_id().to_owned();
    assert_eq!(session_id.len(), 32);
    let response = request(&client, &base, Method::GET, "/v1/terminal/sessions", None)
        .send()
        .await
        .unwrap();
    let text = response.text().await.unwrap();
    assert!(
        text.find("\"session_id\"").unwrap() < text.find("\"state\"").unwrap(),
        "the entry keeps the Python field order: {text}"
    );
    let listed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(listed["sessions"][0]["session_id"], session_id);
    assert_eq!(listed["sessions"][0]["state"], json!({}));
    // Another user sees no session and owns none.
    let response = client
        .get(format!("{base}/v1/terminal/sessions"))
        .bearer_auth("beta")
        .send()
        .await
        .unwrap();
    let listed: Value = response.json().await.unwrap();
    assert_eq!(listed["sessions"], json!([]));
    // The state route reads the published snapshot.
    session.set_state(serde_json::from_str(r#"{"theme":"dark"}"#).unwrap());
    let route = format!("/v1/terminal/sessions/{session_id}");
    let response = request(&client, &base, Method::GET, &route, None)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let state: Value = response.json().await.unwrap();
    assert_eq!(state["session_id"], session_id);
    assert_eq!(state["state"]["theme"], "dark");
    let response = client
        .get(format!("{base}{route}"))
        .bearer_auth("beta")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body["message"],
        "no owned browser session; enable MCP browser control in the terminal"
    );
    // One action reaches the browser and its result comes back verbatim.
    let browser = tokio::spawn(async move {
        let frame = frames.recv().await.unwrap();
        assert_eq!(frame["type"], "action");
        assert_eq!(frame["operation"], "theme");
        assert_eq!(frame["arguments"]["theme"], "light");
        assert!(frame["request_id"].is_string());
        let request_id = frame["request_id"].as_str().unwrap().to_owned();
        // The hub reference reaches the session through the listing.
        (request_id, frame)
    });
    let posted = tokio::spawn({
        let client = client.clone();
        let base = base.clone();
        let route = route.clone();
        async move {
            request(
                &client,
                &base,
                Method::POST,
                &format!("{route}/actions"),
                Some(json!({"operation": "theme", "arguments": {"theme": "light"}})),
            )
            .send()
            .await
            .unwrap()
        }
    });
    let (request_id, frame) = browser.await.unwrap();
    session.resolve(
        &request_id,
        json!({"type": "result", "ok": true, "theme": "light"}),
    );
    let response = posted.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body,
        json!({"type": "result", "ok": true, "theme": "light"})
    );
    assert!(frame["command_id"].is_null());
    // An unknown session is a 404 with the Python message.
    let response = request(
        &client,
        &base,
        Method::POST,
        "/v1/terminal/sessions/00000000000000000000000000000000/actions",
        Some(json!({"operation": "theme"})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body["message"],
        "no owned browser session; enable MCP browser control in the terminal"
    );
}

/// Refuses invalid action bodies with the pydantic field errors.
#[tokio::test]
async fn invalid_action_bodies_are_refused() {
    let hub = Arc::new(Hub::new());
    let base = start(
        Some(hub.clone()),
        Arc::new(StaticTokens::parse("alpha:t1:u1").unwrap()),
    )
    .await;
    let client = Client::new();
    let (session, _frames) = register(&hub);
    let route = format!("/v1/terminal/sessions/{}/actions", session.session_id());
    let response = request(
        &client,
        &base,
        Method::POST,
        &route,
        Some(json!({"operation": "js", "zz": 1})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "VALIDATION_FAILED");
    assert_eq!(body["message"], "The request is invalid.");
    assert_eq!(body["field_errors"][0]["field"], "body.operation");
    assert_eq!(
        body["field_errors"][0]["message"],
        "Input should be 'command', 'workspace', 'drawing', 'replay', \
         'viewport', 'replay_trade', 'theme', 'export', 'screenshot' or 'template'"
    );
    assert_eq!(body["field_errors"][1]["field"], "body.zz");
    assert_eq!(
        body["field_errors"][1]["message"],
        "Extra inputs are not permitted"
    );
}

/// Refuses scoped callers without `strategy:write`.
#[tokio::test]
async fn scoped_callers_are_refused() {
    /// Serves an identity that holds read scopes only.
    struct ReaderAuthenticator;

    /// Implements the read-only identity.
    impl Authenticator for ReaderAuthenticator {
        /// Reports the configured identity.
        fn enabled(&self) -> bool {
            true
        }

        /// Resolves `reader`; every other token is invalid.
        fn authenticate(&self, token: Option<&str>) -> Result<Principal, AuthError> {
            match token {
                Some("reader") => Ok(Principal {
                    tenant_id: "t1".into(),
                    user_id: "u1".into(),
                    scopes: ["market:read"].into_iter().map(str::to_owned).collect(),
                }),
                _ => Err(AuthError::Invalid),
            }
        }
    }

    let hub = Arc::new(Hub::new());
    let base = start(Some(hub.clone()), Arc::new(ReaderAuthenticator)).await;
    let client = Client::new();
    let (session, _frames) = register(&hub);
    let response = client
        .post(format!(
            "{base}/v1/terminal/sessions/{}/actions",
            session.session_id()
        ))
        .bearer_auth("reader")
        .json(&json!({"operation": "theme"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "FORBIDDEN");
    assert_eq!(
        body["message"],
        "strategy:write is required for terminal control"
    );
}

/// Times out an unanswered action and fails one on disconnect.
#[tokio::test]
async fn timeouts_and_disconnects_are_bounded() {
    let hub = Arc::new(Hub::with_ack_timeout(Duration::from_millis(100)));
    let base = start(
        Some(hub.clone()),
        Arc::new(StaticTokens::parse("alpha:t1:u1").unwrap()),
    )
    .await;
    let client = Client::new();
    let (session, mut frames) = register(&hub);
    let route = format!("/v1/terminal/sessions/{}/actions", session.session_id());
    // The browser never answers: the action times out without a retry.
    let started = Instant::now();
    let response = request(
        &client,
        &base,
        Method::POST,
        &route,
        Some(json!({"operation": "theme"})),
    )
    .send()
    .await
    .unwrap();
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "MISSING_DATA");
    assert_eq!(
        body["message"],
        "browser action timed out; completion is uncertain, inspect browser state before retrying"
    );
    let frame = tokio::time::timeout(Duration::from_secs(1), frames.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(frame["request_id"].is_string());
    // A disconnect while waiting fails the request without a retry.
    let posted = tokio::spawn({
        let client = client.clone();
        let route = route.clone();
        let base = base.clone();
        async move {
            request(
                &client,
                &base,
                Method::POST,
                &route,
                Some(json!({"operation": "theme"})),
            )
            .send()
            .await
            .unwrap()
        }
    });
    let frame = tokio::time::timeout(Duration::from_secs(1), frames.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(frame["request_id"].is_string());
    hub.disconnect(&session);
    let response = posted.await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "MISSING_DATA");
    assert_eq!(
        body["message"],
        "browser disconnected; inspect state before retrying a mutation"
    );
    // The session is gone: the listing is empty again.
    let response = request(&client, &base, Method::GET, "/v1/terminal/sessions", None)
        .send()
        .await
        .unwrap();
    let listed: Value = response.json().await.unwrap();
    assert_eq!(listed["sessions"], json!([]));
}

/// Refuses the ninth pending action and an oversized one.
#[tokio::test]
async fn capacity_is_bounded() {
    let hub = Arc::new(Hub::with_ack_timeout(Duration::from_secs(30)));
    let base = start(
        Some(hub.clone()),
        Arc::new(StaticTokens::parse("alpha:t1:u1").unwrap()),
    )
    .await;
    let client = Client::new();
    let (session, mut frames) = register(&hub);
    let route = format!("/v1/terminal/sessions/{}/actions", session.session_id());
    // Eight pending requests fit; the browser never answers them.
    let mut waiting = Vec::new();
    for _ in 0..8 {
        let (client, base, route) = (client.clone(), base.clone(), route.clone());
        waiting.push(tokio::spawn(async move {
            request(
                &client,
                &base,
                Method::POST,
                &route,
                Some(json!({"operation": "theme"})),
            )
            .send()
            .await
            .unwrap()
        }));
    }
    for _ in 0..8 {
        tokio::time::timeout(Duration::from_secs(2), frames.recv())
            .await
            .unwrap()
            .unwrap();
    }
    let response = request(
        &client,
        &base,
        Method::POST,
        &route,
        Some(json!({"operation": "theme"})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "CONFLICT");
    assert_eq!(body["message"], "browser control request capacity exceeded");
    // An action beyond two million characters is refused the same way,
    // on a fresh session whose pending slots are free.
    let (other, _other_frames) = register(&hub);
    let response = request(
        &client,
        &base,
        Method::POST,
        &format!("/v1/terminal/sessions/{}/actions", other.session_id()),
        Some(json!({"operation": "command", "arguments": {"blob": "x".repeat(2_000_001)}})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["message"], "browser control request capacity exceeded");
    drop(waiting);
}
