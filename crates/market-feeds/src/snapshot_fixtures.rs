// SPDX-License-Identifier: MIT
//! Replay of the Python snapshot goldens in
//! `joseph-market-engine/fixtures/snapshots/{venue}/` (see
//! `tools/market_snapshot_goldens.py`).
//!
//! A case lists the venue REST `responses` a snapshot needs, the
//! `instrument_id`, a fixed `now_ms` and the Python adapter's `expected`
//! contract `MarketSnapshot` (stale after 30 s) or `{"error": code}`.
//! [`serve`] answers those responses from a local server by method, path,
//! sorted query and POST body, ignoring the host, so a Rust ticker adapter
//! pointed at it fetches exactly what Python fetched.

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{Method, StatusCode, Uri},
    response::IntoResponse,
};
use joseph_market_core::{MarketError, snapshot::MarketSnapshot};
use serde_json::Value;
use std::{collections::HashMap, fs, path::Path, sync::Arc};
use tokio::{net::TcpListener, task::JoinHandle};

/// Snapshot age limit of the goldens.
pub(crate) const STALE_AFTER_MS: u64 = 30_000;

/// Returns the cases of `venue` as `(file name, case)` pairs.
pub(crate) fn cases(venue: &str) -> Vec<(String, Value)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../joseph-market-engine/fixtures/snapshots")
        .join(venue);
    let mut cases: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let case = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            (name, case)
        })
        .collect();
    cases.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(!cases.is_empty(), "no cases in {}", dir.display());
    cases
}

/// Returns the lookup key of a request without its host, as the Python tool
/// builds it: `METHOD /path?sorted-query [compact sorted JSON body]`.
fn key(method: &str, path: &str, query: &str, body: Option<&Value>) -> String {
    let mut pairs: Vec<(String, String)> = url_pairs(query);
    pairs.sort();
    let query = pairs
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    let mut text = format!("{} {path}?{query}", method.to_ascii_uppercase());
    if let Some(body) = body {
        text.push(' ');
        text.push_str(&sorted_json(body));
    }
    text
}

/// Splits and percent-decodes a query string.
fn url_pairs(query: &str) -> Vec<(String, String)> {
    reqwest::Url::parse(&format!("http://local/?{query}"))
        .map(|url| {
            url.query_pairs()
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect()
        })
        .unwrap_or_default()
}

/// Serializes `value` compactly with sorted object keys, like Python's
/// `json.dumps(sort_keys=True, separators=(",", ":"))`.
fn sorted_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            let items: Vec<_> = keys
                .into_iter()
                .map(|key| format!("{}:{}", Value::String(key.clone()), sorted_json(&map[key])))
                .collect();
            format!("{{{}}}", items.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(sorted_json).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

/// Recorded responses by request key.
type Responses = Arc<HashMap<String, (u16, String)>>;

/// Answers a request with its recorded response, or 404.
async fn answer(
    State(responses): State<Responses>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    let json = (!body.is_empty())
        .then(|| serde_json::from_slice::<Value>(&body).ok())
        .flatten();
    let key = key(
        method.as_str(),
        uri.path(),
        uri.query().unwrap_or_default(),
        json.as_ref(),
    );
    match responses.get(&key) {
        Some((status, text)) => (
            StatusCode::from_u16(*status).unwrap(),
            [("content-type", "application/json")],
            text.clone(),
        ),
        None => (
            StatusCode::NOT_FOUND,
            [("content-type", "application/json")],
            format!("{{\"unexpected\":{}}}", Value::String(key)),
        ),
    }
}

/// Serves the responses of `case` on a local port; returns its base URL
/// (`http://127.0.0.1:{port}`) and the server task.
pub(crate) async fn serve(case: &Value) -> (String, JoinHandle<()>) {
    let mut responses = HashMap::new();
    for item in case["responses"].as_array().unwrap() {
        let url = reqwest::Url::parse(item["url"].as_str().unwrap()).unwrap();
        let key = key(
            item["method"].as_str().unwrap(),
            url.path(),
            url.query().unwrap_or_default(),
            item.get("json"),
        );
        let status =
            u16::try_from(item.get("status").and_then(Value::as_u64).unwrap_or(200)).unwrap();
        responses.insert(key, (status, item["body"].as_str().unwrap().to_owned()));
    }
    let app = Router::new()
        .fallback(answer)
        .with_state(Arc::new(responses));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (base, task)
}

/// Returns Python's error code for a Rust market error, as the v1 API
/// maps it.
pub(crate) fn code(err: &MarketError) -> &'static str {
    match err {
        MarketError::InvalidRequest(_) => "VALIDATION_FAILED",
        MarketError::NotFound(_) => "NOT_FOUND",
        MarketError::MissingData(_) => "MISSING_DATA",
        MarketError::RateLimited => "RATE_LIMITED",
        _ => "VENUE_UNAVAILABLE",
    }
}

/// Checks that `actual` matches the golden of `case` named `name`.
pub(crate) fn check(name: &str, case: &Value, actual: Result<MarketSnapshot, MarketError>) {
    let now = case["now_ms"].as_u64().unwrap();
    let body = match actual {
        Ok(snapshot) => snapshot.to_contract(now, STALE_AFTER_MS),
        Err(err) => serde_json::json!({ "error": code(&err) }),
    };
    assert_eq!(body, case["expected"], "{name}");
}
