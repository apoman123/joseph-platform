// SPDX-License-Identifier: MIT
//! Shared test fixtures: a mock Market HTTP API, an in-process server and a
//! raw newline-delimited JSON-RPC client.

#![allow(dead_code)]

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::RETRY_AFTER},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use joseph_market_mcp::{
    catalog::Catalog,
    client::ApiClient,
    confirm::ConfirmationPolicy,
    gate::Grants,
    grants::{DevToken, GrantVerifier},
    server::{Credential, JosephServer, Settings, Shared},
};
use joseph_market_store::{ConnectionRecord, ConnectionStore, MemoryConnections};
use ring::hmac;
use rmcp::ServiceExt;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::Notify,
};

/// Bearer token the tests use for the calling tenant.
pub const TOKEN: &str = "tenant-a-token";
/// Path the mock serves slowly, for timeout, cancellation and concurrency tests.
pub const SLOW_PATH: &str = "/v1/scripts/catalog";
/// Read-only tool backed by [`SLOW_PATH`].
pub const SLOW_TOOL: &str = "market_get_scripts_catalog";
/// Side-effecting market tool that needs the write grant.
pub const WRITE_TOOL: &str = "market_delete_scripts_script_id";
/// Trading tool that needs the trade grant.
pub const TRADE_TOOL: &str = "execution_delete_accounts_account_id_live_consent";
/// How long a test waits for any single message.
const WAIT: Duration = Duration::from_secs(60);

/// One request the mock received.
#[derive(Clone, Debug)]
pub struct Hit {
    /// HTTP method.
    pub method: String,
    /// Request path.
    pub path: String,
    /// Raw query string, if any.
    pub query: Option<String>,
    /// Authorization header value, if any.
    pub authorization: Option<String>,
}

/// Observable state of the mock API.
#[derive(Default)]
pub struct MockState {
    /// Every request in arrival order.
    pub hits: Mutex<Vec<Hit>>,
    /// Slow requests whose connection was dropped before they finished.
    pub aborted: AtomicUsize,
    /// Signalled whenever a slow request starts.
    pub started: Notify,
}

impl MockState {
    /// Returns the requests received on `path`.
    pub fn hits_on(&self, path: &str) -> Vec<Hit> {
        self.hits
            .lock()
            .expect("mock state lock")
            .iter()
            .filter(|hit| hit.path == path)
            .cloned()
            .collect()
    }

    /// Returns the number of requests received.
    pub fn count(&self) -> usize {
        self.hits.lock().expect("mock state lock").len()
    }
}

/// A running mock Market and Execution API.
pub struct Mock {
    /// Origin URL, e.g. `http://127.0.0.1:1234`.
    pub origin: String,
    /// Shared observable state.
    pub state: Arc<MockState>,
}

/// Counts a slow request as aborted unless it completes.
struct AbortGuard {
    /// State to update.
    state: Arc<MockState>,
    /// Whether the handler finished normally.
    finished: bool,
}

impl Drop for AbortGuard {
    /// Records an abort if the handler future was dropped early.
    fn drop(&mut self) {
        if !self.finished {
            self.state.aborted.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Starts the mock API on an ephemeral loopback port.
pub async fn mock() -> Mock {
    let state = Arc::new(MockState::default());
    let app = Router::new().fallback(handle).with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let origin = format!("http://{}", listener.local_addr().expect("mock address"));
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("mock server");
    });
    Mock { origin, state }
}

/// Answers one mock API `request` according to its path and records it.
async fn handle(State(state): State<Arc<MockState>>, request: Request) -> Response {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let headers: &HeaderMap = request.headers();
    state.hits.lock().expect("mock state lock").push(Hit {
        method: method.clone(),
        path: path.clone(),
        query: request.uri().query().map(str::to_owned),
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
    });
    match (method.as_str(), path.as_str()) {
        ("GET", "/v1/venues") => Json(json!({"venues": [{"venue": "mock"}]})).into_response(),
        ("GET", "/v1/heatmap/catalog") => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"code": "UNAUTHENTICATED", "message": format!("token {TOKEN} is not valid")})),
        )
            .into_response(),
        ("GET", "/v1/heatmap") => (
            StatusCode::TOO_MANY_REQUESTS,
            [(RETRY_AFTER, "7")],
            Json(json!({"code": "RATE_LIMITED", "message": "slow down"})),
        )
            .into_response(),
        ("GET", SLOW_PATH) => {
            let mut guard = AbortGuard {
                state: state.clone(),
                finished: false,
            };
            state.started.notify_one();
            tokio::time::sleep(Duration::from_secs(30)).await;
            guard.finished = true;
            Json(json!({"scripts": []})).into_response()
        }
        ("DELETE", p) if p.starts_with("/v1/scripts/") => StatusCode::NO_CONTENT.into_response(),
        ("DELETE", p) if p.starts_with("/v1/accounts/") => Json(json!({"ok": true})).into_response(),
        _ => (
            StatusCode::NOT_FOUND,
            Json(json!({"code": "NOT_FOUND", "message": "no route"})),
        )
            .into_response(),
    }
}

/// Returns shared server state for `origin` with `grants`, `confirmation`,
/// `max_calls` concurrent calls and an upstream `timeout`.
pub fn shared(
    origin: &str,
    grants: Grants,
    confirmation: ConfirmationPolicy,
    max_calls: usize,
    timeout: Duration,
) -> Arc<Shared> {
    let catalog = Catalog::bundled().expect("bundled catalog");
    let client = ApiClient::new(origin, origin, timeout).expect("client");
    Shared::new(
        catalog,
        client,
        Settings {
            grants,
            confirmation,
            max_concurrent_calls: max_calls,
            ..Settings::default()
        },
    )
}

/// Starts an in-process server for `shared` state with the test token and
/// returns a raw client connected to it.
pub fn connect(shared: Arc<Shared>) -> Wire {
    let (client_side, server_side) = tokio::io::duplex(1 << 20);
    let (server_read, server_write) = tokio::io::split(server_side);
    let server = JosephServer::new(shared, Credential::Fixed(Arc::from(TOKEN)));
    tokio::spawn(async move {
        if let Ok(running) = server.serve((server_read, server_write)).await {
            let _ = running.waiting().await;
        }
    });
    let (read, write) = tokio::io::split(client_side);
    Wire::new(read, write)
}

/// A raw newline-delimited JSON-RPC client.
pub struct Wire {
    /// Outgoing byte stream.
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    /// Incoming line reader.
    reader: BufReader<Box<dyn AsyncRead + Unpin + Send>>,
    /// Next request ID.
    next_id: i64,
}

impl Wire {
    /// Wraps a `read` and `write` stream pair.
    pub fn new(
        read: impl AsyncRead + Unpin + Send + 'static,
        write: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Self {
        Self {
            writer: Box::new(write),
            reader: BufReader::new(Box::new(read)),
            next_id: 1,
        }
    }

    /// Writes one JSON-RPC `message`.
    pub async fn send(&mut self, message: &Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .await
            .expect("write message");
        self.writer.flush().await.expect("flush message");
    }

    /// Reads the next message, failing the test after sixty seconds.
    pub async fn next(&mut self) -> Value {
        let mut line = String::new();
        let read = tokio::time::timeout(WAIT, self.reader.read_line(&mut line))
            .await
            .expect("message before timeout")
            .expect("read message");
        assert!(read > 0, "server closed the stream");
        serde_json::from_str(&line).expect("JSON-RPC message")
    }

    /// Sends request `method` with `params` and returns its ID.
    pub async fn request(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        id
    }

    /// Reads messages until the response to request `id`, skipping
    /// notifications and other responses.
    pub async fn response(&mut self, id: i64) -> Value {
        loop {
            let message = self.next().await;
            if message.get("id") == Some(&json!(id)) && message.get("method").is_none() {
                return message;
            }
        }
    }

    /// Sends request `method` with `params` and returns its response.
    pub async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.request(method, params).await;
        self.response(id).await
    }

    /// Runs the 2025-11-25 initialize handshake declaring client
    /// `capabilities` and returns the initialize result.
    pub async fn initialize(&mut self, capabilities: Value) -> Value {
        let response = self
            .call(
                "initialize",
                json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": capabilities,
                    "clientInfo": {"name": "test", "version": "1"},
                }),
            )
            .await;
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        response["result"].clone()
    }

    /// Calls tool `name` with `arguments` and returns the JSON-RPC response.
    pub async fn tool(&mut self, name: &str, arguments: Value) -> Value {
        self.call("tools/call", json!({"name": name, "arguments": arguments}))
            .await
    }
}

/// Returns the structured error object of an `isError` tool `response`.
pub fn tool_error(response: &Value) -> Value {
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(true),
        "expected a tool error: {response}"
    );
    let text = result["content"][0]["text"].as_str().expect("error text");
    serde_json::from_str::<Value>(text).expect("JSON error")["error"].clone()
}

/// Returns the `2026-07-28` per-request `_meta` declaring `capabilities`.
pub fn inline_meta(capabilities: Value) -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": capabilities,
    })
}

/// Fixture signing material of the test grants, at least 32 bytes.
pub const GRANT_KEY: &str = "test-grant-key-0123456789abcdef0123456789abcdef";
/// Fixture resource URL of the test grants.
pub const GRANT_RESOURCE: &str = "http://localhost:8000/mcp";

/// Returns the current UTC epoch seconds.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Returns the configured identities the test grants resolve to: the
/// first tenant's grant to [`TOKEN`], the second's to `tenant-b-token`.
pub fn dev_tokens() -> Vec<DevToken> {
    vec![
        DevToken {
            token: TOKEN.to_owned(),
            tenant_id: "t1".to_owned(),
            user_id: "u1".to_owned(),
        },
        DevToken {
            token: "tenant-b-token".to_owned(),
            tenant_id: "t2".to_owned(),
            user_id: "u2".to_owned(),
        },
    ]
}

/// Signs one HS256 JWT with `key` for `resource`, `connection_id`,
/// `tenant_id`/`user_id` and `scopes`, expiring at `expires_at`.
pub fn sign_jwt(
    key: &str,
    resource: &str,
    connection_id: &str,
    tenant_id: &str,
    user_id: &str,
    scopes: &[&str],
    expires_at: i64,
) -> String {
    let scope = scopes
        .iter()
        .map(|scope| format!("\"{scope}\""))
        .collect::<Vec<_>>()
        .join(",");
    let payload = format!(
        "{{\"iss\":\"{resource}\",\"aud\":\"{resource}\",\"sub\":\"{user_id}\",\"tenant_id\":\"{tenant_id}\",\"jti\":\"{connection_id}\",\"scope\":[{scope}],\"iat\":{},\"exp\":{}}}",
        now(),
        expires_at
    );
    let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"HS256\",\"typ\":\"JWT\"}");
    let claims = URL_SAFE_NO_PAD.encode(payload.as_bytes());
    let signing_input = format!("{header}.{claims}");
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()),
        signing_input.as_bytes(),
    );
    format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(tag.as_ref()))
}

/// Signs one grant JWT with the fixture [`GRANT_KEY`] for
/// [`GRANT_RESOURCE`].
pub fn grant_jwt(
    connection_id: &str,
    tenant_id: &str,
    user_id: &str,
    scopes: &[&str],
    expires_at: i64,
) -> String {
    sign_jwt(
        GRANT_KEY,
        GRANT_RESOURCE,
        connection_id,
        tenant_id,
        user_id,
        scopes,
        expires_at,
    )
}

/// Returns a store holding one grant row per entry of `rows`:
/// `connection_id`, `tenant_id`, `user_id`, space-separated `scopes` and
/// `expires_at`.
pub async fn grant_store(rows: &[(&str, &str, &str, &str, i64)]) -> Arc<MemoryConnections> {
    let store = Arc::new(MemoryConnections::default());
    for (connection_id, tenant_id, user_id, scopes, expires_at) in rows {
        store
            .insert(&ConnectionRecord {
                connection_id: (*connection_id).to_owned(),
                tenant_id: (*tenant_id).to_owned(),
                user_id: (*user_id).to_owned(),
                name: "test".to_owned(),
                scopes: (*scopes).to_owned(),
                expires_at: *expires_at,
                revoked: false,
            })
            .await
            .expect("insert grant");
    }
    store
}

/// Returns the verifier the HTTP tests serve with: the fixture resource
/// and key over `store`.
pub async fn verifier(store: Arc<MemoryConnections>) -> Arc<GrantVerifier> {
    Arc::new(
        GrantVerifier::new(store, GRANT_RESOURCE, Some(GRANT_KEY), dev_tokens())
            .await
            .expect("verifier"),
    )
}
