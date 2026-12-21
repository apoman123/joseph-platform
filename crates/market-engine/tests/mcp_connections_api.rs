// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Exercises the MCP connection routes end to end: the one-time grant
//! issuance, the owned listing without secrets, the revocation, every
//! refusal and the 401 envelope, against a SQLite file database migrated
//! by the shared engine store, as the Python service answers them.

mod support;

use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthError, AuthPolicy, Authenticator, Principal, StaticTokens},
    },
    app_with,
    demo::{self, DemoVenue},
    mcp::connections::{Authority, ConnectionInput, ConnectionStore, SqlConnections},
};
use joseph_market_store::SqlStore;
use reqwest::{Client, StatusCode};
use ring::hmac;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use support::serve;

/// The canonical resource URL of the tests.
const RESOURCE: &str = "http://localhost:8000/mcp";
/// The explicit signing key of the tests, at least 32 bytes.
const SIGNING_KEY: &str = "integration-key-0123456789abcdef0123456789abcdef";

/// Counter that keeps the SQLite file names of parallel tests unique.
static FILES: AtomicU64 = AtomicU64::new(0);

/// A principal authenticator serving fixed identities: `writer` holds the
/// mutation scope, `reader` only read scopes.
struct FixedAuthenticator;

impl Authenticator for FixedAuthenticator {
    /// Reports the configured identities.
    fn enabled(&self) -> bool {
        true
    }

    /// Resolves `writer` and `reader`; every other token is invalid.
    fn authenticate(&self, token: Option<&str>) -> Result<Principal, AuthError> {
        match token {
            Some("writer") => Ok(Principal {
                tenant_id: "t1".into(),
                user_id: "u1".into(),
                scopes: ["strategy:write"].into_iter().map(str::to_owned).collect(),
            }),
            Some("reader") => Ok(Principal {
                tenant_id: "t1".into(),
                user_id: "u2".into(),
                scopes: ["market:read"].into_iter().map(str::to_owned).collect(),
            }),
            _ => Err(AuthError::Invalid),
        }
    }
}

/// Serves the connection routes over a fresh migrated SQLite file with
/// `authorities` wired; returns the base URL and the temporary file.
async fn start(authenticator: Arc<dyn Authenticator>, with_database: bool) -> (String, PathBuf) {
    let path = std::env::temp_dir().join(format!(
        "joseph-mcp-connections-{}-{}.db",
        std::process::id(),
        FILES.fetch_add(1, Ordering::SeqCst)
    ));
    // Three slashes keep the absolute temp path absolute under the
    // store's SQLAlchemy URL semantics on every platform.
    let url = format!(
        "sqlite:///{}",
        path.display().to_string().replace('\\', "/")
    );
    let clock = support::TestClock::at(support::NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let mcp_connections = if with_database {
        let store = SqlStore::connect(&url).await.unwrap();
        store.migrate().await.unwrap();
        let connections = Arc::new(SqlConnections::connect(&url).await.unwrap());
        Some(Arc::new(
            Authority::new(connections, RESOURCE, Some(SIGNING_KEY))
                .await
                .unwrap(),
        ))
    } else {
        None
    };
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator,
            required: false,
        },
        mcp_connections,
        ..V1Options::default()
    };
    let market = Market::new(venue, clock.clone());
    let (app, _) = app_with(market, clock, PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    (format!("http://{addr}"), path)
}

/// Removes the temporary database and its sidecar files.
fn cleanup(path: PathBuf) {
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

/// Decodes one base64url JWT segment without padding.
fn segment(segment: &str) -> Vec<u8> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bits = 0u32;
    let mut length = 0;
    let mut out = Vec::new();
    for character in segment.chars() {
        let value = ALPHABET
            .iter()
            .position(|entry| *entry == character as u8)
            .unwrap_or_else(|| panic!("base64url character {character}"));
        bits = (bits << 6) | value as u32;
        length += 6;
        if length >= 8 {
            length -= 8;
            out.push((bits >> length) as u8);
        }
    }
    out
}

/// Returns the claims of the fixture token's payload segment.
fn claims(token: &str) -> Value {
    let mut parts = token.split('.');
    let header: Value = serde_json::from_slice(&segment(parts.next().unwrap())).unwrap();
    assert_eq!(
        header,
        json!({"alg": "HS256", "typ": "JWT"}),
        "the PyJWT header"
    );
    serde_json::from_slice(&segment(parts.next().unwrap())).unwrap()
}

/// Verifies the HS256 signature of `token` against `SIGNING_KEY`.
fn signature_holds(token: &str) -> bool {
    let mut parts = token.split('.');
    let (Some(header), Some(claims), Some(signature)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, SIGNING_KEY.as_bytes());
    let tag = hmac::sign(&key, format!("{header}.{claims}").as_bytes());
    tag.as_ref() == segment(signature).as_slice()
}

/// Returns the current UTC epoch seconds.
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// Sends a request with the `writer` identity.
fn request(
    client: &Client,
    base: &str,
    method: reqwest::Method,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> reqwest::RequestBuilder {
    let mut request = client
        .request(method, format!("{base}{path}"))
        .bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    request
}

/// Every unauthenticated call is a 401 contract error.
#[tokio::test]
async fn anonymous_calls_are_unauthenticated() {
    let (base, path) = start(Arc::new(StaticTokens::parse("alpha:t1:u1").unwrap()), true).await;
    let client = Client::new();
    for (method, route) in [
        (reqwest::Method::GET, "/v1/mcp/connections"),
        (reqwest::Method::POST, "/v1/mcp/connections"),
        (
            reqwest::Method::DELETE,
            "/v1/mcp/connections/11111111-2222-4333-8444-555555555555",
        ),
    ] {
        let response = client
            .request(method, format!("{base}{route}"))
            .json(&json!({"name": "x"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["code"], "UNAUTHENTICATED");
        assert_eq!(body["message"], "Sign in to use this endpoint.");
        assert_eq!(body["retryable"], false);
        support::without_trace(body.clone());
    }
    cleanup(path);
}

/// Issues, lists, revokes and refuses through the HTTP surface.
#[tokio::test]
async fn grants_round_trip_over_http() {
    let (base, path) = start(
        Arc::new(StaticTokens::parse("alpha:t1:u1,beta:t2:u1").unwrap()),
        true,
    )
    .await;
    let client = Client::new();
    // The empty listing carries the public endpoint URL.
    let response = request(
        &client,
        &base,
        reqwest::Method::GET,
        "/v1/mcp/connections",
        "alpha",
        None,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let text = response.text().await.unwrap();
    assert_eq!(
        text, r#"{"connections":[],"url":"http://localhost:8000/mcp"}"#,
        "the empty listing is the Python body"
    );
    // Creation answers 201 with the one-time grant in the Python field
    // order and a resource-bound HS256 token.
    let before = now_secs();
    let response = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/v1/mcp/connections",
        "alpha",
        Some(json!({"name": "my bot", "write": true, "trade": true})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let text = response.text().await.unwrap();
    let positions = [
        text.find("\"connection_id\"").unwrap(),
        text.find("\"url\"").unwrap(),
        text.find("\"token\"").unwrap(),
        text.find("\"scopes\"").unwrap(),
        text.find("\"expires_at\"").unwrap(),
    ];
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "the grant serializes in the Python field order: {text}"
    );
    let grant: Value = serde_json::from_str(&text).unwrap();
    let connection_id = grant["connection_id"].as_str().unwrap().to_owned();
    assert_eq!(connection_id.len(), 36);
    assert_eq!(grant["url"], RESOURCE);
    assert_eq!(grant["scopes"], json!(["read", "write", "trade"]));
    assert!(
        signature_holds(grant["token"].as_str().unwrap()),
        "the HS256 signature"
    );
    let token_claims = claims(grant["token"].as_str().unwrap());
    assert_eq!(token_claims["iss"], RESOURCE);
    assert_eq!(token_claims["aud"], RESOURCE);
    assert_eq!(token_claims["sub"], "u1");
    assert_eq!(token_claims["tenant_id"], "t1");
    assert_eq!(token_claims["jti"], connection_id);
    assert_eq!(token_claims["scope"], json!(["read", "write", "trade"]));
    assert!(token_claims["iat"].as_i64().unwrap() >= before);
    assert_eq!(
        token_claims["exp"].as_i64().unwrap() - token_claims["iat"].as_i64().unwrap(),
        86_400,
        "the default lifetime is one day"
    );
    assert_eq!(grant["expires_at"], token_claims["exp"]);
    // The listing shows the owned row without any credential, in the
    // stored column order.
    let response = request(
        &client,
        &base,
        reqwest::Method::GET,
        "/v1/mcp/connections",
        "alpha",
        None,
    )
    .send()
    .await
    .unwrap();
    let text = response.text().await.unwrap();
    let listed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(listed["url"], RESOURCE);
    assert_eq!(listed["connections"].as_array().unwrap().len(), 1);
    let row = &listed["connections"][0];
    assert_eq!(row["connection_id"], connection_id);
    assert_eq!(row["tenant_id"], "t1");
    assert_eq!(row["user_id"], "u1");
    assert_eq!(row["name"], "my bot");
    assert_eq!(row["scopes"], json!(["read", "write", "trade"]));
    assert_eq!(row["expires_at"], grant["expires_at"]);
    assert_eq!(row["revoked"], false);
    let order = [
        "\"connection_id\"",
        "\"tenant_id\"",
        "\"user_id\"",
        "\"name\"",
        "\"scopes\"",
        "\"expires_at\"",
        "\"revoked\"",
    ];
    let found: Vec<usize> = order
        .iter()
        .map(|key| {
            text.find(key)
                .unwrap_or_else(|| panic!("missing {key} in {text}"))
        })
        .collect();
    assert!(
        found.windows(2).all(|pair| pair[0] < pair[1]),
        "the column order"
    );
    // Another tenant sees nothing of it.
    let response = request(
        &client,
        &base,
        reqwest::Method::GET,
        "/v1/mcp/connections",
        "beta",
        None,
    )
    .send()
    .await
    .unwrap();
    let listed: Value = response.json().await.unwrap();
    assert_eq!(listed["connections"], json!([]));
    // Revocation is a 204 with an empty body; the row stays visible and
    // flagged, and revoking twice still succeeds.
    let route = format!("/v1/mcp/connections/{connection_id}");
    let response = request(
        &client,
        &base,
        reqwest::Method::DELETE,
        &route,
        "alpha",
        None,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(response.text().await.unwrap(), "");
    let response = request(
        &client,
        &base,
        reqwest::Method::DELETE,
        &route,
        "alpha",
        None,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = request(
        &client,
        &base,
        reqwest::Method::GET,
        "/v1/mcp/connections",
        "alpha",
        None,
    )
    .send()
    .await
    .unwrap();
    let listed: Value = response.json().await.unwrap();
    assert_eq!(listed["connections"][0]["revoked"], true);
    // An unowned or unknown identifier is a 404 contract error.
    let response = request(
        &client,
        &base,
        reqwest::Method::DELETE,
        &route,
        "beta",
        None,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "NOT_FOUND");
    assert_eq!(body["message"], "MCP connection not found");
    let response = request(
        &client,
        &base,
        reqwest::Method::DELETE,
        "/v1/mcp/connections/00000000-0000-4000-8000-000000000000",
        "alpha",
        None,
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    cleanup(path);
}

/// Refuses trading without writes, scoped mutation grants and invalid
/// bodies with the Python messages.
#[tokio::test]
async fn refusals_match_python() {
    let (base, path) = start(Arc::new(FixedAuthenticator), true).await;
    let client = Client::new();
    // Trading without writes is a 422 domain validation error.
    let response = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/v1/mcp/connections",
        "writer",
        Some(json!({"name": "trader", "trade": true})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "VALIDATION_FAILED");
    assert_eq!(
        body["message"],
        "trading permission requires write permission"
    );
    // A scoped reader cannot grant write permission.
    let response = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/v1/mcp/connections",
        "reader",
        Some(json!({"name": "reader bot", "write": true})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "FORBIDDEN");
    assert_eq!(
        body["message"],
        "the current user cannot grant write permission"
    );
    // An unscoped writer may, and a read-only request always fits.
    let response = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/v1/mcp/connections",
        "writer",
        Some(json!({"name": "full bot", "write": true})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let response = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/v1/mcp/connections",
        "reader",
        Some(json!({"name": "reader bot"})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    // The pydantic field errors arrive as one `body.<field>` entry each.
    let response = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/v1/mcp/connections",
        "writer",
        Some(json!({"write": 1, "lifetime_s": 1, "zz": 2})),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "VALIDATION_FAILED");
    assert_eq!(body["message"], "The request is invalid.");
    assert_eq!(
        body["field_errors"],
        json!([
            {"field": "body.name", "message": "Field required"},
            {"field": "body.write", "message": "Input should be a valid boolean"},
            {"field": "body.lifetime_s", "message": "Input should be greater than or equal to 60"},
            {"field": "body.zz", "message": "Extra inputs are not permitted"},
        ])
    );
    cleanup(path);
}

/// Without a database the routes answer 422 `UNSUPPORTED`, and the
/// terminal routes stay available.
#[tokio::test]
async fn connections_need_a_database() {
    let (base, path) = start(Arc::new(StaticTokens::parse("alpha:t1:u1").unwrap()), false).await;
    let client = Client::new();
    let response = client
        .get(format!("{base}/v1/mcp/connections"))
        .bearer_auth("alpha")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "UNSUPPORTED");
    assert_eq!(
        body["message"],
        "mcp connections need a database; set JOSEPH_RUST_DATABASE_URL"
    );
    cleanup(path);
}

/// The issued token verifies against the persisted generated key when no
/// explicit key is configured, and a second authority reuses it.
#[tokio::test]
async fn generated_keys_persist_across_authorities() {
    let path = std::env::temp_dir().join(format!(
        "joseph-mcp-generated-{}-{}.db",
        std::process::id(),
        FILES.fetch_add(1, Ordering::SeqCst)
    ));
    // Three slashes keep the absolute temp path absolute under the
    // store's SQLAlchemy URL semantics on every platform.
    let url = format!(
        "sqlite:///{}",
        path.display().to_string().replace('\\', "/")
    );
    let store = SqlStore::connect(&url).await.unwrap();
    store.migrate().await.unwrap();
    let first = Arc::new(
        Authority::new(
            Arc::new(SqlConnections::connect(&url).await.unwrap()),
            RESOURCE,
            None,
        )
        .await
        .unwrap(),
    );
    let principal = Principal {
        tenant_id: "t1".into(),
        user_id: "u1".into(),
        scopes: Default::default(),
    };
    let input = ConnectionInput::parse(json!({"name": "gen"}).as_object().expect("an object"))
        .expect("a valid input");
    let grant = first.issue(&principal, &input).await.unwrap();
    // The generated key was persisted privately; a second authority over
    // the same database reuses it and verifies the very same token.
    let reader = Arc::new(SqlConnections::connect(&url).await.unwrap());
    let stored = reader
        .signing_key()
        .await
        .unwrap()
        .expect("the generated key was persisted");
    let key = hmac::Key::new(hmac::HMAC_SHA256, stored.as_bytes());
    let mut parts = grant.token().split('.');
    let (header, claims, signature) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let tag = hmac::sign(&key, format!("{header}.{claims}").as_bytes());
    assert_eq!(
        tag.as_ref(),
        segment(signature).as_slice(),
        "the stored key signs"
    );
    let second = Authority::new(
        Arc::new(SqlConnections::connect(&url).await.unwrap()),
        RESOURCE,
        None,
    )
    .await
    .unwrap();
    let input2 = ConnectionInput::parse(json!({"name": "gen2"}).as_object().expect("an object"))
        .expect("a valid input");
    let again = second.issue(&principal, &input2).await.unwrap();
    let mut parts = again.token().split('.');
    let signing_input = format!("{}.{}", parts.next().unwrap(), parts.next().unwrap());
    let tag = hmac::sign(&key, signing_input.as_bytes());
    assert_eq!(
        tag.as_ref(),
        segment(again.token().split('.').next_back().unwrap()).as_slice(),
        "the reused key signs the second issuance"
    );
    cleanup(path);
}
