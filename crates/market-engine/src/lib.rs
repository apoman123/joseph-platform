// SPDX-License-Identifier: AGPL-3.0-only
//! Axum HTTP and WebSocket adapters for the OpenTern migration slice.

pub mod fixture;
mod orderbook;

use axum::{
    Json, Router,
    extract::{
        Path, Query, State, WebSocketUpgrade,
        rejection::QueryRejection,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use futures_util::{Stream, StreamExt};
use joseph_contracts::{CandleBatch, Instrument, StreamEnvelope, Timeframe};
use joseph_market_core::{Clock, HistoryQuery, LiveMode, Market, MarketError, Series};
use joseph_market_feeds::overview::{BinanceSpotOverview, SpotBoard};
use joseph_market_feeds::upstox::{NiftyBoard, NiftyOverview};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    future::pending,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

static NEXT_EVENT: AtomicU64 = AtomicU64::new(1);

/// Typed v1 events of one subscribed channel, or recoverable feed errors.
type EventStream = Pin<Box<dyn Stream<Item = Result<(&'static str, Value), MarketError>> + Send>>;

/// Supplies real UTC epoch milliseconds to production transport adapters.
pub struct SystemClock;

impl Clock for SystemClock {
    /// Returns elapsed milliseconds since the Unix epoch, or zero before it.
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
}

/// Services and static assets available to the local migration server.
#[derive(Clone)]
struct App {
    /// Read-only market use cases.
    market: Market,
    /// Clock used for stream envelope emission.
    clock: Arc<dyn Clock>,
    /// Directory containing generated JavaScript and Wasm assets.
    wasm_dir: PathBuf,
    /// True when the market uses synthetic fixtures.
    fixture_mode: bool,
}

/// Mounts the v1 candle routes, fixture overviews and the browser spike.
pub fn router(
    market: Market,
    clock: Arc<dyn Clock>,
    wasm_dir: PathBuf,
    fixture_mode: bool,
) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/app.js"),
                )
            }),
        )
        .route(
            "/app.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../web/app.css"),
                )
            }),
        )
        .route("/wasm/{file}", get(wasm_asset))
        .route("/spike/config", get(config))
        .route("/spike/overview", get(overview))
        .route("/v1/candles", get(candles))
        .route("/v1/market/orderbook", get(orderbook::orderbook))
        .route("/v1/stream/market", get(upgrade))
        .with_state(App {
            market,
            clock,
            wasm_dir,
            fixture_mode,
        })
}

/// Adds the Binance board to an internal Market helper router. The caller
/// binds this router to loopback and enforces tenant entitlements in Market.
pub fn with_binance_spot_overview(app: Router, overview: Arc<BinanceSpotOverview>) -> Router {
    app.route(
        "/internal/v1/overview/binance-spot",
        get(move || spot_overview(overview.clone())),
    )
}

/// Returns the ranked board or a v1 upstream failure to the calling Market service.
async fn spot_overview(overview: Arc<BinanceSpotOverview>) -> Result<Json<SpotBoard>, ApiError> {
    Ok(Json(overview.snapshot().await?))
}

/// Adds the NIFTY 500 source to the private loopback feed helper.
pub fn with_nifty_overview(app: Router, overview: Arc<NiftyOverview>) -> Router {
    app.route(
        "/internal/v1/overview/nifty500",
        get(move || nifty_overview(overview.clone())),
    )
}

/// Returns the entitled NIFTY snapshot or a versioned provider error to Market.
async fn nifty_overview(overview: Arc<NiftyOverview>) -> Result<Json<NiftyBoard>, ApiError> {
    Ok(Json(overview.snapshot().await?))
}

/// Describes whether the chart source is synthetic and provides its current time.
async fn config(State(app): State<App>) -> Json<Value> {
    Json(json!({"fixture": app.fixture_mode, "now_ms": app.clock.now_ms()}))
}

/// Serves the fixed, synthetic three-board snapshot for the browser spike.
async fn overview() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        include_str!("../fixtures/overview.json"),
    )
}

/// Serves an allowlisted generated asset or reports that it has yet to be built.
async fn wasm_asset(State(app): State<App>, Path(file): Path<String>) -> Response {
    let content_type = match file.as_str() {
        "terminal_web.js" => "text/javascript",
        "terminal_web_bg.wasm" => "application/wasm",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    match tokio::fs::read(app.wasm_dir.join(file)).await {
        Ok(content) => ([(header::CONTENT_TYPE, content_type)], content).into_response(),
        Err(_) => (
            StatusCode::NOT_FOUND,
            "Build the terminal Wasm assets first",
        )
            .into_response(),
    }
}

/// HTTP parameters for the supported v1 candle query.
#[derive(Deserialize)]
struct CandleQuery {
    /// Canonical `{venue}:{market_type}:{venue_market_id}` instrument ID.
    instrument_id: Instrument,
    /// Supported v1 interval, serialized as `tf` in the query string.
    tf: Timeframe,
    /// Optional inclusive UTC start in milliseconds.
    from_ms: Option<u64>,
    /// Optional exclusive UTC end in milliseconds.
    to_ms: Option<u64>,
    /// Optional maximum number of bars from 1 to 5000.
    limit: Option<u64>,
    /// Optional v1 transport policy.
    feed_mode: Option<String>,
}

/// Maps the candle request to the read-only market service or a v1 error response.
async fn candles(
    State(app): State<App>,
    query: Result<Query<CandleQuery>, QueryRejection>,
) -> Result<Json<CandleBatch>, ApiError> {
    let Query(query) = query.map_err(|_| {
        MarketError::InvalidRequest("invalid candle query or series outside the Rust slice")
    })?;
    let series = Series {
        instrument: query.instrument_id,
        timeframe: query.tf,
    };
    match query.feed_mode.as_deref() {
        Some("REPLAY") => return Err(ApiError::MissingReplay),
        Some("AUTO" | "NATIVE_WS" | "REST_POLL" | "EXTERNAL_VENDOR") | None => {}
        Some(_) => return Err(MarketError::InvalidRequest("invalid feed_mode").into()),
    }
    let history = HistoryQuery {
        from_ms: query.from_ms,
        to_ms: query.to_ms,
        limit: query.limit,
    };
    Ok(Json(app.market.history(series, history).await?))
}

/// Failure returned by the local HTTP adapter.
#[derive(Debug)]
enum ApiError {
    /// Error from the market service or its provider.
    Market(MarketError),
    /// The requested production replay service is outside the slice.
    MissingReplay,
}

impl From<MarketError> for ApiError {
    /// Wraps a market error as an HTTP adapter error.
    fn from(err: MarketError) -> Self {
        Self::Market(err)
    }
}

impl IntoResponse for ApiError {
    /// Builds the v1 error envelope without exposing provider or parser details.
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::MissingReplay => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "MISSING_DATA",
                "no replay source configured".to_owned(),
            ),
            Self::Market(err) => {
                let (status, code) = error_status(&err);
                (status, code, err.to_string())
            }
        };
        let trace_id = event_id();
        let body = json!({
            "code": code, "message": message, "trace_id": trace_id,
            "retryable": status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS,
            "field_errors": [], "source_status": null,
        });
        (status, [("x-trace-id", trace_id)], Json(body)).into_response()
    }
}

/// Returns the v1 HTTP status and error discriminator for `err`.
fn error_status(err: &MarketError) -> (StatusCode, &'static str) {
    match err {
        MarketError::InvalidRequest(_) => (StatusCode::UNPROCESSABLE_ENTITY, "VALIDATION_FAILED"),
        MarketError::RateLimited => (StatusCode::TOO_MANY_REQUESTS, "RATE_LIMITED"),
        _ => (StatusCode::SERVICE_UNAVAILABLE, "VENUE_UNAVAILABLE"),
    }
}

/// Deserializes the supported v1 subscription, unsubscription and ping actions.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ClientMessage {
    /// Requests one candle channel.
    Subscribe {
        /// Channel specs supplied by the client.
        channels: Vec<Channel>,
        /// Last sequenced event, if resuming a client connection.
        last_sequence: Option<u64>,
    },
    /// Releases the channel if it matches the active subscription.
    Unsubscribe {
        /// Channel specs to release.
        channels: Vec<Channel>,
    },
    /// Requests a heartbeat control envelope.
    Ping,
}

/// A v1 subscription channel request.
#[derive(Deserialize)]
struct Channel {
    /// Channel discriminator: `candles` or `orderbook`.
    channel: String,
    /// Canonical instrument to subscribe to.
    instrument_id: Instrument,
    /// Supported UTC candle interval; required for candles only.
    timeframe: Option<Timeframe>,
    /// Omitted or `AUTO` for the venue's live transport with recovery,
    /// `NATIVE_WS` for a pushing venue or `REST_POLL` for a polled one.
    feed_mode: Option<String>,
}

/// The live data a resolved channel streams.
enum Target {
    /// Candle updates of one series.
    Candles(Series),
    /// Views of one instrument's live order book.
    Book(Instrument),
}

impl Channel {
    /// Returns the wire key and target of a candle or order-book channel in a known mode.
    fn key(&self) -> Result<(String, Target), MarketError> {
        let mode = self.feed_mode.as_deref().unwrap_or("AUTO");
        match (self.channel.as_str(), self.timeframe) {
            ("orderbook", None) if matches!(mode, "AUTO" | "NATIVE_WS") => {
                let key = format!("orderbook:{}", self.instrument_id);
                Ok((key, Target::Book(self.instrument_id.clone())))
            }
            ("candles", Some(timeframe)) if matches!(mode, "AUTO" | "NATIVE_WS" | "REST_POLL") => {
                let series = Series {
                    instrument: self.instrument_id.clone(),
                    timeframe,
                };
                let key = format!("candles:{}:{}", self.instrument_id, timeframe);
                let key = if mode == "AUTO" {
                    key
                } else {
                    format!("{key}:{mode}")
                };
                Ok((key, Target::Candles(series)))
            }
            _ => Err(MarketError::InvalidRequest(
                "the Rust slice serves candle channels in AUTO, NATIVE_WS or REST_POLL mode and orderbook channels without a timeframe in AUTO or NATIVE_WS mode",
            )),
        }
    }

    /// Returns the wire key and target when `market` serves the channel in
    /// its requested mode.
    fn resolve(&self, market: &Market) -> Result<(String, Target), MarketError> {
        let (key, target) = self.key()?;
        let series = match &target {
            Target::Candles(series) => series,
            Target::Book(instrument) => {
                orderbook::books_of(market)?.capabilities(instrument)?;
                return Ok((key, target));
            }
        };
        let live = market.capabilities(series)?.live;
        match (self.feed_mode.as_deref(), live) {
            (Some("NATIVE_WS"), LiveMode::Polling { .. }) => Err(MarketError::InvalidRequest(
                "the venue has no native candle stream; use AUTO or REST_POLL",
            )),
            (Some("REST_POLL"), LiveMode::NativeWebSocket) => Err(MarketError::InvalidRequest(
                "the venue streams candles natively; use AUTO or NATIVE_WS",
            )),
            _ => Ok((key, target)),
        }
    }
}

/// Opens the shared live feed of `target` on `market` as typed v1 events.
fn open(market: &Market, target: Target) -> Result<EventStream, MarketError> {
    Ok(match target {
        Target::Candles(series) => Box::pin(
            market
                .subscribe(series)?
                .map(|update| update.map(|candle| ("candle.updated", json!(candle)))),
        ),
        Target::Book(instrument) => Box::pin(
            orderbook::books_of(market)?
                .subscribe(instrument)?
                .map(|update| update.map(|book| ("orderbook.updated", json!(*book)))),
        ),
    })
}

/// Upgrades a same-origin browser or native client connection with bounded messages.
async fn upgrade(State(app): State<App>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if let Some(origin) = headers.get(header::ORIGIN) {
        let host = headers
            .get(header::HOST)
            .and_then(|host| host.to_str().ok());
        let authority = origin.to_str().ok().and_then(|value| {
            value
                .strip_prefix("http://")
                .or_else(|| value.strip_prefix("https://"))
        });
        if host.is_none() || host != authority {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    ws.max_message_size(8 * 1024)
        .max_frame_size(8 * 1024)
        .on_upgrade(move |socket| market_socket(socket, app))
        .into_response()
}

/// Pumps one subscription for `socket`, handles v1 control messages and drops
/// the feed when the client closes or unsubscribes.
async fn market_socket(mut socket: WebSocket, app: App) {
    let mut stream: Option<EventStream> = None;
    let mut active = None;
    let mut sequence = 0;
    let mut ticker = tokio::time::interval(Duration::from_secs(15));
    ticker.tick().await;
    loop {
        let (kind, payload, channel, cursor) = tokio::select! {
            _ = ticker.tick() => ("heartbeat", json!({}), None, 0),
            input = socket.recv() => match input {
                Some(Ok(Message::Text(raw))) => match serde_json::from_str::<ClientMessage>(&raw) {
                    Ok(ClientMessage::Subscribe { channels, last_sequence }) => {
                        match channels.as_slice() {
                            [spec] => match spec.resolve(&app.market).and_then(|(key, target)| {
                                if active.as_ref() != Some(&key) {
                                    stream = Some(open(&app.market, target)?);
                                    active = Some(key.clone());
                                }
                                Ok(key)
                            }) {
                                Ok(key) => {
                                    if last_sequence.is_some() {
                                        let ack = envelope("subscribed", json!({"channels": [key]}), None, 0, app.clock.now_ms());
                                        if !send(&mut socket, ack).await { break; }
                                        ("snapshot_required", json!({"reason": "connection has no replay buffer", "channels": [key]}), None, 0)
                                    } else {
                                        ("subscribed", json!({"channels": [key]}), None, 0)
                                    }
                                }
                                Err(err) => ("error", stream_error(&err), None, 0),
                            },
                            _ => ("error", json!({"code": "VALIDATION_FAILED", "message": "send one candle channel"}), None, 0),
                        }
                    }
                    Ok(ClientMessage::Unsubscribe { channels }) => {
                        if channels.iter().filter_map(|spec| spec.key().ok()).any(|(key, _)| active.as_ref() == Some(&key)) {
                            active = None;
                            stream = None;
                        }
                        ("subscribed", json!({"channels": active.iter().collect::<Vec<_>>() }), None, 0)
                    }
                    Ok(ClientMessage::Ping) => ("heartbeat", json!({}), None, 0),
                    Err(_) => ("error", json!({"code": "VALIDATION_FAILED", "message": "unsupported market stream request"}), None, 0),
                },
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                _ => continue,
            },
            update = async {
                match stream.as_mut() {
                    Some(stream) => stream.next().await,
                    None => pending().await,
                }
            } => match update {
                Some(Ok((kind, payload))) => {
                    sequence += 1;
                    (kind, payload, active.clone(), sequence)
                }
                Some(Err(MarketError::SnapshotRequired)) => {
                    let channels = active.take().into_iter().collect::<Vec<_>>();
                    stream = None;
                    ("snapshot_required", json!({"reason": "candle stream must be resubscribed", "channels": channels}), None, 0)
                }
                Some(Err(err)) => ("error", stream_error(&err), None, 0),
                None => {
                    active = None;
                    stream = None;
                    continue;
                }
            },
        };
        let output = envelope(kind, payload, channel, cursor, app.clock.now_ms());
        if !send(&mut socket, output).await {
            break;
        }
    }
}

/// Formats `err` as the payload of a v1 WebSocket error.
fn stream_error(err: &MarketError) -> Value {
    json!({"code": error_status(err).1, "message": err.to_string()})
}

/// Sends a v1 `message` on `socket`, returning false on failure or timeout.
async fn send(socket: &mut WebSocket, message: StreamEnvelope) -> bool {
    let Ok(raw) = serde_json::to_string(&message) else {
        return false;
    };
    matches!(
        tokio::time::timeout(
            Duration::from_secs(5),
            socket.send(Message::Text(raw.into()))
        )
        .await,
        Ok(Ok(()))
    )
}

/// Builds a v1 envelope using the supplied event, payload, channel, cursor and UTC time.
fn envelope(
    kind: &'static str,
    payload: Value,
    channel: Option<String>,
    sequence: u64,
    event_ts_ms: u64,
) -> StreamEnvelope {
    StreamEnvelope {
        kind,
        payload,
        channel,
        sequence,
        event_ts_ms,
        schema_version: 1,
        event_id: event_id(),
        correlation_id: None,
    }
}

/// Returns an identifier unique in this server process.
fn event_id() -> String {
    format!("rust-market-{}", NEXT_EVENT.fetch_add(1, Ordering::Relaxed))
}
