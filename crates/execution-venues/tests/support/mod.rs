// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Shared helpers of the venue integration tests: a scripted mock venue
//! (HTTP), fixture loading, adapter construction and result
//! serialization in the format of `tools/execution_venue_goldens.py`.

#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use futures_util::StreamExt;
use joseph_execution_core::error::ExecutionError;
use joseph_execution_core::memory::ManualClock;
use joseph_execution_core::ports::{
    Clock, PortResult, VenueAccountSnapshot, VenueEvent, VenueFill, VenueOrderRequest,
    VenueOrderState, VenuePosition,
};
use joseph_execution_venues::credentials::StaticCredentials;
use joseph_execution_venues::directory::{KnownOrder, StaticDirectory};
use joseph_execution_venues::live::{StreamingAdapter, VenueDeps, VenueOptions};
use joseph_execution_venues::runtime::VenueRuntime;
use joseph_execution_venues::testing::{Script, ScriptedConnector};
use joseph_execution_venues::timer::ManualTimer;
use joseph_execution_venues::ws::Frame;
use rust_decimal::Decimal;
use serde_json::{Value, json};

/// Transport headers whose values differ between HTTP stacks.
pub const DROPPED_HEADERS: &[&str] = &[
    "host",
    "accept",
    "accept-encoding",
    "connection",
    "content-length",
];

/// One scripted answer.
#[derive(Debug, Clone)]
pub struct Scripted {
    /// Expected method.
    pub method: String,
    /// Expected path.
    pub path: String,
    /// Answer status.
    pub status: u16,
    /// Answer headers.
    pub headers: Vec<(String, String)>,
    /// Answer body.
    pub body: String,
}

/// One received request.
#[derive(Debug, Clone, PartialEq)]
pub struct Received {
    /// Method.
    pub method: String,
    /// Path.
    pub path: String,
    /// Raw query string.
    pub query: String,
    /// Lower-cased headers other than [`DROPPED_HEADERS`].
    pub headers: BTreeMap<String, String>,
    /// Body text, `None` when empty.
    pub body: Option<String>,
}

/// Mock venue state.
#[derive(Debug, Default)]
struct MockState {
    /// Answers still to give.
    script: VecDeque<Scripted>,
    /// Requests received.
    received: Vec<Received>,
    /// Requests that did not match the script.
    mismatches: Vec<String>,
}

/// A scripted HTTP venue on 127.0.0.1.
pub struct MockVenue {
    /// `http://127.0.0.1:<port>`.
    pub base_url: String,
    /// Script and records.
    state: Arc<Mutex<MockState>>,
    /// Runtime serving the venue.
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for MockVenue {
    /// Stops the runtime without blocking (async tests drop it too).
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Records `request` and answers with the next scripted response.
async fn answer(
    state: Arc<Mutex<MockState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response<Body> {
    let received = Received {
        method: method.as_str().to_owned(),
        path: uri.path().to_owned(),
        query: uri.query().unwrap_or("").to_owned(),
        headers: headers
            .iter()
            .filter(|(k, _)| !DROPPED_HEADERS.contains(&k.as_str()))
            .map(|(k, v)| {
                (
                    k.as_str().to_lowercase(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect(),
        body: (!body.is_empty()).then(|| String::from_utf8_lossy(&body).into_owned()),
    };
    let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
    let next = state.script.pop_front();
    let label = format!("{} {}", received.method, received.path);
    state.received.push(received);
    match next {
        Some(entry) if format!("{} {}", entry.method, entry.path) == label => {
            let mut response = Response::builder().status(entry.status);
            for (k, v) in &entry.headers {
                response = response.header(k, v);
            }
            response
                .body(Body::from(entry.body))
                .unwrap_or_else(|_| Response::new(Body::empty()))
        }
        other => {
            state.mismatches.push(format!(
                "got {label}, expected {:?}",
                other.map(|e| format!("{} {}", e.method, e.path))
            ));
            let mut response = Response::new(Body::from("unscripted"));
            *response.status_mut() = StatusCode::from_u16(599).unwrap_or(StatusCode::IM_A_TEAPOT);
            response
        }
    }
}

impl MockVenue {
    /// Starts a venue answering `script` in order from an async test.
    pub async fn start_async(script: Vec<Scripted>) -> Self {
        tokio::task::spawn_blocking(move || Self::start(script))
            .await
            .expect("the mock venue starts")
    }

    /// Starts a venue answering `script` in order (outside async code).
    pub fn start(script: Vec<Scripted>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("the mock runtime starts");
        let state = Arc::new(Mutex::new(MockState {
            script: script.into(),
            ..MockState::default()
        }));
        let shared = Arc::clone(&state);
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("a local port is free");
        let address = listener.local_addr().expect("the listener has an address");
        let app = axum::Router::new().fallback(move |request: Request<Body>| {
            let state = Arc::clone(&shared);
            async move {
                let (parts, body) = request.into_parts();
                let bytes = axum::body::to_bytes(body, 1 << 22)
                    .await
                    .unwrap_or_default();
                answer(state, parts.method, parts.uri, parts.headers, bytes).await
            }
        });
        runtime.spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{address}"),
            state,
            runtime: Some(runtime),
        }
    }

    /// Returns the requests received so far.
    pub fn received(&self) -> Vec<Received> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .received
            .clone()
    }

    /// Returns the requests that did not match the script.
    pub fn mismatches(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .mismatches
            .clone()
    }

    /// Returns how many scripted answers were never used.
    pub fn unused(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .script
            .len()
    }
}

/// Returns the path of fixture `name`.
pub fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// Loads fixture `name` as JSON.
pub fn fixture(name: &str) -> Value {
    let text = std::fs::read_to_string(fixture_path(name)).expect("the fixture exists");
    serde_json::from_str(&text).expect("the fixture is JSON")
}

/// Returns the text of an optional JSON string.
pub fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// Returns the scripted answers of a golden case's `http` list.
pub fn scripted(http: &Value) -> Vec<Scripted> {
    http.as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|exchange| {
            let response = &exchange["response"];
            Scripted {
                method: text(&exchange["method"]).unwrap_or_default(),
                path: text(&exchange["path"]).unwrap_or_default(),
                status: u16::try_from(response["status"].as_u64().unwrap_or(200)).unwrap_or(200),
                headers: response["headers"]
                    .as_object()
                    .map(|h| {
                        h.iter()
                            .map(|(k, v)| (k.clone(), text(v).unwrap_or_default()))
                            .collect()
                    })
                    .unwrap_or_default(),
                body: text(&response["body"]).unwrap_or_default(),
            }
        })
        .collect()
}

/// Returns the requests recorded in a golden case's `http` list.
pub fn expected_requests(http: &Value) -> Vec<Received> {
    http.as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|exchange| Received {
            method: text(&exchange["method"]).unwrap_or_default(),
            path: text(&exchange["path"]).unwrap_or_default(),
            query: text(&exchange["query"]).unwrap_or_default(),
            headers: exchange["headers"]
                .as_object()
                .map(|h| {
                    h.iter()
                        .map(|(k, v)| (k.clone(), text(v).unwrap_or_default()))
                        .collect()
                })
                .unwrap_or_default(),
            body: text(&exchange["body"]),
        })
        .collect()
}

/// Returns the scripted WebSocket connections of a golden case.
pub fn ws_scripts(ws: &Value) -> Vec<Script> {
    ws["scripts"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|script| Script {
            frames: script["frames"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(
                    |frame| match frame.get("binary_hex").and_then(Value::as_str) {
                        Some(hex) => Frame::Binary(
                            data_encoding::HEXLOWER_PERMISSIVE
                                .decode(hex.as_bytes())
                                .expect("binary frames are hex"),
                        ),
                        None => Frame::Text(text(frame).unwrap_or_default()),
                    },
                )
                .collect(),
            error: script["error"]
                .as_bool()
                .unwrap_or(false)
                .then(|| joseph_execution_venues::errors::unavailable("scripted drop")),
            refuse: script["refuse"]
                .as_bool()
                .unwrap_or(false)
                .then(|| joseph_execution_venues::errors::unavailable("scripted refusal")),
        })
        .collect()
}

/// What a golden case needs to build an adapter.
pub struct Harness {
    /// Collaborators.
    pub deps: VenueDeps,
    /// Wall clock.
    pub clock: Arc<ManualClock>,
    /// Monotonic clock.
    pub timer: Arc<ManualTimer>,
    /// WebSocket connector.
    pub connector: Arc<ScriptedConnector>,
}

/// Builds the collaborators of golden `case` at `now_ms`, with every URL
/// key in `url_keys` pointing at `base_url`.
pub fn harness(case: &Value, now_ms: i64, base_url: &str, url_keys: &[&str]) -> Harness {
    let clock = Arc::new(ManualClock::new(now_ms));
    let timer = Arc::new(ManualTimer::default());
    let connector = Arc::new(ScriptedConnector::new(
        ws_scripts(&case["ws"]),
        Arc::clone(&timer),
    ));
    let credentials = match case["credentials"].as_object() {
        None => StaticCredentials::default(),
        Some(fields) => StaticCredentials::new(BTreeMap::from([(
            "acct".to_owned(),
            fields
                .iter()
                .map(|(k, v)| (k.clone(), text(v).unwrap_or_default()))
                .collect(),
        )])),
    };
    let options = &case["options"];
    let mut venue_options = VenueOptions {
        live_trading_enabled: options["live_trading_enabled"].as_bool().unwrap_or(true),
        sandbox: options["sandbox"].as_bool().unwrap_or(false),
        ..VenueOptions::default()
    };
    if let Some(window) = options["recv_window_ms"].as_i64() {
        venue_options.recv_window_ms = window;
    }
    if let Some(bps) = options["market_slippage_bps"].as_i64() {
        venue_options.market_slippage_bps = bps;
    }
    let known = case["known"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|k| KnownOrder {
            exchange_order_id: text(&k["exchange_order_id"]),
            ..KnownOrder::new(
                k["client_order_id"].as_str().unwrap_or_default(),
                k["instrument_id"].as_str().unwrap_or_default(),
                k["order_type"]
                    .as_str()
                    .unwrap_or("limit")
                    .parse()
                    .expect("known order types are valid"),
            )
        })
        .collect();
    let mut deps = VenueDeps::new(
        Arc::new(credentials),
        Arc::clone(&clock) as Arc<dyn Clock>,
        VenueRuntime::new().expect("the venue runtime starts"),
    );
    deps.options = venue_options;
    deps.directory = Arc::new(StaticDirectory { known });
    deps.connector = Arc::clone(&connector) as Arc<_>;
    deps.timer = Arc::clone(&timer) as Arc<_>;
    deps.jitter = Arc::new(|| 0.5);
    deps.urls = url_keys
        .iter()
        .map(|k| ((*k).to_owned(), base_url.to_owned()))
        .collect();
    Harness {
        deps,
        clock,
        timer,
        connector,
    }
}

/// Formats an optional decimal like the contract.
fn fmt(value: Option<Decimal>) -> Value {
    value.map_or(Value::Null, |d| {
        Value::String(joseph_execution_core::decimals::fmt(d))
    })
}

/// Serializes an order state like the generator.
pub fn state_json(state: &VenueOrderState) -> Value {
    json!({
        "client_order_id": state.client_order_id,
        "exchange_order_id": state.exchange_order_id,
        "status": state.status.as_str(),
        "filled_base": fmt(Some(state.filled_base)),
        "reason": state.reason,
        "ts_ms": state.ts_ms,
    })
}

/// Serializes a fill like the generator.
pub fn fill_json(fill: &VenueFill) -> Value {
    json!({
        "exchange_fill_id": fill.exchange_fill_id,
        "client_order_id": fill.client_order_id,
        "price": fmt(Some(fill.price)),
        "quantity_base": fmt(Some(fill.quantity_base)),
        "fee": fmt(Some(fill.fee)),
        "fee_asset": fill.fee_asset,
        "liquidity": fill.liquidity,
        "ts_ms": fill.ts_ms,
    })
}

/// Serializes a position like the generator.
pub fn position_json(position: &VenuePosition) -> Value {
    json!({
        "instrument_id": position.instrument_id,
        "signed_qty": fmt(Some(position.signed_qty)),
        "entry_price": fmt(position.entry_price),
        "unmanaged_note": position.unmanaged_note,
    })
}

/// Serializes a snapshot like the generator.
pub fn snapshot_json(snapshot: &VenueAccountSnapshot) -> Value {
    json!({
        "equity": fmt(Some(snapshot.equity)),
        "available_margin": fmt(Some(snapshot.available_margin)),
        "currency": snapshot.currency,
        "ts_ms": snapshot.ts_ms,
        "settled_cash": fmt(snapshot.settled_cash),
        "unsettled_cash": fmt(snapshot.unsettled_cash),
    })
}

/// Serializes a stream event like the generator.
pub fn event_json(event: &VenueEvent) -> Value {
    json!({
        "account_id": event.account_id,
        "sequence": event.sequence,
        "order": event.order.as_ref().map(state_json),
        "fill": event.fill.as_ref().map(fill_json),
        "position": event.position.as_ref().map(position_json),
        "balance": event.balance.as_ref().map(snapshot_json),
        "resync": event.resync,
    })
}

/// Serializes an error like the generator.
pub fn error_json(err: &ExecutionError) -> Value {
    json!({
        "class": err.class_name(),
        "code": err.code.as_str(),
        "message": err.message,
        "retryable": err.retryable,
        "details": err.details,
    })
}

/// Parses an optional decimal argument.
fn dec(value: &Value) -> Option<Decimal> {
    value
        .as_str()
        .map(|t| t.parse().expect("decimal arguments are valid"))
}

/// Builds the order request of a golden `submit_order` step.
pub fn order_request(args: &Value) -> VenueOrderRequest {
    let parse = |key: &str, default: &str| args[key].as_str().unwrap_or(default).to_owned();
    VenueOrderRequest {
        account_id: "acct".to_owned(),
        instrument_id: parse("instrument_id", ""),
        client_order_id: parse("client_order_id", ""),
        side: parse("side", "buy").parse().expect("sides are valid"),
        order_type: parse("order_type", "limit")
            .parse()
            .expect("types are valid"),
        quantity_base: parse("quantity_base", "0")
            .parse()
            .expect("quantities are valid"),
        time_in_force: parse("time_in_force", "GTC")
            .parse()
            .expect("TIFs are valid"),
        reduce_only: args["reduce_only"].as_bool().unwrap_or(false),
        limit_price: dec(&args["limit_price"]),
        trigger_price: dec(&args["trigger_price"]),
        trigger_basis: args["trigger_basis"]
            .as_str()
            .map(|b| b.parse().expect("bases are valid")),
        leverage: parse("leverage", "1").parse().expect("leverages are valid"),
        margin_mode: parse("margin_mode", "isolated")
            .parse()
            .expect("margin modes are valid"),
        outside_rth: false,
    }
}

/// Wraps a port call outcome like the generator.
fn outcome(result: PortResult<Value>) -> Value {
    match result {
        Ok(value) => json!({ "result": value }),
        Err(err) => json!({ "error": error_json(&err) }),
    }
}

/// Runs one golden step on `adapter`, moving `h`'s clocks for `advance`.
pub fn run_step(adapter: &Arc<dyn StreamingAdapter>, h: &Harness, step: &Value) -> Value {
    let args = &step["args"];
    let cid = args["client_order_id"].as_str().unwrap_or_default();
    match step["op"].as_str().unwrap_or_default() {
        "advance" => {
            h.timer.advance(args["seconds"].as_f64().unwrap_or(0.0));
            h.clock.advance(args["ms"].as_i64().unwrap_or(0));
            json!({ "result": null })
        }
        "capabilities" => outcome(adapter.capabilities("acct").map(|c| c.to_contract())),
        "health" => outcome(adapter.health().map(|h| json!(h.as_str()))),
        "account_snapshot" => outcome(adapter.account_snapshot("acct").map(|s| snapshot_json(&s))),
        "list_open_orders" => outcome(
            adapter
                .list_open_orders("acct")
                .map(|o| Value::Array(o.iter().map(state_json).collect())),
        ),
        "list_positions" => outcome(
            adapter
                .list_positions("acct")
                .map(|p| Value::Array(p.iter().map(position_json).collect())),
        ),
        "list_recent_fills" => outcome(
            adapter
                .list_recent_fills("acct", args["since_ms"].as_i64().unwrap_or(0))
                .map(|f| Value::Array(f.iter().map(fill_json).collect())),
        ),
        "submit_order" => outcome(adapter.submit_order(&order_request(args)).map(|r| {
            json!({
                "accepted": r.accepted,
                "state": state_json(&r.state),
                "fills": r.fills.iter().map(fill_json).collect::<Vec<_>>(),
            })
        })),
        "cancel_order" => outcome(adapter.cancel_order("acct", cid).map(|s| state_json(&s))),
        "amend_order" => outcome(
            adapter
                .amend_order(
                    "acct",
                    cid,
                    dec(&args["limit_price"]),
                    dec(&args["trigger_price"]),
                    dec(&args["quantity_base"]),
                )
                .map(|s| state_json(&s)),
        ),
        "get_order_by_client_id" => outcome(
            adapter
                .get_order_by_client_id("acct", cid)
                .map(|s| s.as_ref().map_or(Value::Null, state_json)),
        ),
        "stream" => run_stream(
            adapter,
            usize::try_from(args["count"].as_u64().unwrap_or(1)).unwrap_or(1),
        ),
        other => panic!("unknown op {other}"),
    }
}

/// Takes up to `count` events of `adapter`'s stream, keeping an ending
/// error.
fn run_stream(adapter: &Arc<dyn StreamingAdapter>, count: usize) -> Value {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("the test runtime starts");
    let mut stream = adapter.stream_account_events("acct");
    runtime.block_on(async move {
        let mut events = Vec::new();
        let mut error = None;
        while events.len() < count {
            match stream.next().await {
                Some(Ok(event)) => events.push(event_json(&event)),
                Some(Err(err)) => {
                    error = Some(error_json(&err));
                    break;
                }
                None => break,
            }
        }
        match error {
            Some(error) => json!({ "error": error, "result": events }),
            None => json!({ "result": events }),
        }
    })
}

/// Replays every case of `<venue>-goldens.json` with adapters made by
/// `build`, pointing `url_keys` at a mock venue, and asserts identical
/// requests, frames and outcomes; returns the number of cases.
pub fn replay(
    venue: &str,
    url_keys: &[&str],
    build: impl Fn(VenueDeps) -> Arc<dyn StreamingAdapter>,
) -> usize {
    replay_with(venue, url_keys, build, |_, r, _| r, |_, f, _| f)
}

/// Replays like [`replay`], comparing requests and sent frames after
/// `request` and `frame` rewrite them; both get the case and whether the
/// value is the Rust adapter's (`true`) or the recorded Python one.
pub fn replay_with(
    venue: &str,
    url_keys: &[&str],
    build: impl Fn(VenueDeps) -> Arc<dyn StreamingAdapter>,
    request: impl Fn(&Value, Received, bool) -> Received,
    frame: impl Fn(&Value, String, bool) -> String,
) -> usize {
    let fixture = fixture(&format!("{venue}-goldens.json"));
    let now_ms = fixture["now_ms"].as_i64().expect("the fixture has now_ms");
    let cases = fixture["cases"].as_array().expect("the fixture has cases");
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        let mock = MockVenue::start(scripted(&case["http"]));
        let h = harness(case, now_ms, &mock.base_url, url_keys);
        let adapter = build(h.deps.clone());
        for (index, step) in case["steps"].as_array().into_iter().flatten().enumerate() {
            let got = run_step(&adapter, &h, step);
            let mut expected = serde_json::Map::new();
            for key in ["result", "error"] {
                if let Some(value) = step.get(key) {
                    expected.insert(key.to_owned(), value.clone());
                }
            }
            assert_eq!(
                got,
                Value::Object(expected),
                "{venue}/{name}: step {index} ({}) differs",
                step["op"]
            );
        }
        assert!(
            mock.mismatches().is_empty(),
            "{venue}/{name}: {:?}",
            mock.mismatches()
        );
        let expected = expected_requests(&case["http"]);
        let received = mock.received();
        assert_eq!(
            received.len(),
            expected.len(),
            "{venue}/{name}: request count"
        );
        for (index, (got, want)) in received.iter().zip(&expected).enumerate() {
            assert_eq!(
                request(case, got.clone(), true),
                request(case, want.clone(), false),
                "{venue}/{name}: request {index} differs"
            );
        }
        assert_eq!(mock.unused(), 0, "{venue}/{name}: unused answers");
        if case.get("ws").is_some() {
            let urls: Vec<String> = case["ws"]["urls"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(text)
                .collect();
            assert_eq!(h.connector.urls(), urls, "{venue}/{name}: stream URLs");
            let sent: Vec<Vec<String>> = case["ws"]["sent"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|frames| {
                    frames
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(text)
                        .map(|f| frame(case, f, false))
                        .collect()
                })
                .collect();
            let got: Vec<Vec<String>> = h
                .connector
                .sent()
                .into_iter()
                .map(|frames| frames.into_iter().map(|f| frame(case, f, true)).collect())
                .collect();
            assert_eq!(got, sent, "{venue}/{name}: frames sent");
        }
    }
    cases.len()
}
