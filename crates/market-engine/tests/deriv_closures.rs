// SPDX-License-Identifier: AGPL-3.0-only
//! Deriv streams across market closures through a local mock of the public
//! WebSocket: trading times prove a weekend quiet, so a stream opened or
//! reconnected while the market is closed repairs, waits without retrying
//! and resumes when trading does, while a missing bar in trading hours
//! stays a gap that is retried.

use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message as ServerMessage, WebSocket},
    },
    response::Response,
    routing::get,
};
use futures_util::StreamExt;
use jiff::civil::{Date, Weekday};
use joseph_contracts::{Candle, MarketType, Timeframe, Venue};
use joseph_market_core::{
    CandleStream, Clock, Market, MarketDataPort, MarketError, MarketRouter, Series,
};
use joseph_market_feeds::deriv::{Deriv, DerivEndpoints};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};

/// One minute in milliseconds.
const MINUTE: u64 = 60_000;
/// One hour in milliseconds.
const HOUR: u64 = 3_600_000;
/// 2026-12-04 20:58:30 UTC, a Friday, shortly before the FX close.
const FRIDAY_LATE: u64 = 1_796_417_910_000;
/// 2026-12-04 21:00:00 UTC, when the mock FX market closes for the weekend.
const FRIDAY_CLOSE: u64 = 1_796_418_000_000;
/// 2026-12-05 12:00:30 UTC, a Saturday.
const SATURDAY: u64 = 1_796_472_030_000;
/// 2026-12-06 21:00:00 UTC, when the mock FX market opens again.
const SUNDAY_OPEN: u64 = 1_796_590_800_000;
/// 2026-12-09 12:00:30 UTC, a Wednesday in trading hours.
const WEDNESDAY: u64 = 1_796_817_630_000;

/// Fake clock, scenario switches and counters shared by the mock and the market.
#[derive(Default)]
struct MockDeriv {
    /// Fake UTC epoch milliseconds.
    now: AtomicU64,
    /// Start of a trading-hours bar history omits, or zero for none.
    missing_ms: AtomicU64,
    /// Clock reading the first open subscription moves to before it
    /// closes, or zero to keep the first subscription open.
    close_first_at: AtomicU64,
    /// History requests answered.
    history_requests: AtomicU64,
    /// Trading-times requests answered.
    schedule_requests: AtomicU64,
    /// Candle subscriptions requested.
    subscriptions: AtomicU64,
    /// Subscriptions rejected with `MarketIsClosed`.
    closed_replies: AtomicU64,
}

impl Clock for MockDeriv {
    /// Returns the epoch milliseconds set by the scenario.
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Returns the mock `frxEURGBP` hours on `weekday` as `trading_times`
/// opening and closing lists: closed on Saturday, opening at 21:00 on
/// Sunday and closing at 21:00 on Friday.
fn hours(weekday: Weekday) -> (&'static str, &'static str) {
    match weekday {
        Weekday::Saturday => ("--", "--"),
        Weekday::Sunday => ("21:00:00", "23:59:59"),
        Weekday::Friday => ("00:00:00", "21:00:00"),
        _ => ("00:00:00", "23:59:59"),
    }
}

/// Returns whether the mock FX market trades at `ms` UTC.
fn open_at(ms: u64) -> bool {
    let weekday = jiff::Timestamp::from_millisecond(ms as i64)
        .unwrap()
        .to_zoned(jiff::tz::TimeZone::UTC)
        .weekday();
    let of_day = ms % (24 * HOUR);
    match weekday {
        Weekday::Saturday => false,
        Weekday::Sunday => of_day >= 21 * HOUR,
        Weekday::Friday => of_day < 21 * HOUR,
        _ => true,
    }
}

/// Answers a `trading_times` `request` for its date.
fn schedule_reply(request: &Value) -> String {
    let date: Date = request["trading_times"].as_str().unwrap().parse().unwrap();
    let (open, close) = hours(date.weekday());
    json!({
        "echo_req": request, "msg_type": "trading_times", "req_id": request["req_id"],
        "trading_times": {"markets": [{"name": "Forex", "submarkets": [{"name": "Major Pairs", "symbols": [
            {"name": "EUR/GBP", "underlying_symbol": "frxEURGBP",
             "times": {"open": [open], "close": [close], "settlement": "23:59:59"}},
            {"name": "Volatility 100 Index", "underlying_symbol": "R_100",
             "times": {"open": ["00:00:00"], "close": ["23:59:59"], "settlement": "23:59:59"}},
        ]}]}]},
    })
    .to_string()
}

/// Formats one candle opening at `epoch` seconds.
fn row(epoch: u64) -> Value {
    json!({"epoch": epoch, "open": 1.10531, "high": 1.1056, "low": 1.105, "close": 1.10535})
}

/// Answers a history `request` with one-minute candles in its inclusive
/// bounds while the market trades, without the omitted bar, newest
/// `count` kept.
fn history_reply(request: &Value, missing_ms: u64) -> String {
    assert_eq!(request["ticks_history"], "frxEURGBP");
    assert_eq!(request["granularity"], 60);
    let count = request["count"].as_u64().unwrap() as usize;
    let start = request["start"].as_u64().unwrap();
    let end: u64 = request["end"].as_str().unwrap().parse().unwrap();
    let epochs: Vec<u64> = (start.div_ceil(60) * 60..=end)
        .step_by(60)
        .filter(|epoch| open_at(epoch * 1_000) && epoch * 1_000 != missing_ms)
        .collect();
    let rows: Vec<Value> = epochs[epochs.len().saturating_sub(count)..]
        .iter()
        .map(|epoch| row(*epoch))
        .collect();
    json!({"candles": rows, "echo_req": request, "msg_type": "candles", "req_id": request["req_id"]})
        .to_string()
}

/// Sends `frame` as a text message, reporting whether the client still listens.
async fn send(socket: &mut WebSocket, frame: String) -> bool {
    socket.send(ServerMessage::Text(frame.into())).await.is_ok()
}

/// Upgrades a mock public connection.
async fn upgrade(State(mock): State<Arc<MockDeriv>>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| session(socket, mock))
}

/// Serves history and trading-times requests until a subscription turns
/// the connection into a candle stream.
async fn session(mut socket: WebSocket, mock: Arc<MockDeriv>) {
    while let Some(Ok(message)) = socket.recv().await {
        let ServerMessage::Text(raw) = message else {
            continue;
        };
        let request: Value = serde_json::from_str(raw.as_str()).unwrap();
        let reply = if request.get("ping").is_some() {
            json!({"msg_type": "ping", "ping": "pong"}).to_string()
        } else if request["subscribe"] == 1 {
            return stream(socket, mock, request).await;
        } else if request.get("trading_times").is_some() {
            mock.schedule_requests.fetch_add(1, Ordering::SeqCst);
            schedule_reply(&request)
        } else {
            mock.history_requests.fetch_add(1, Ordering::SeqCst);
            history_reply(&request, mock.missing_ms.load(Ordering::SeqCst))
        };
        if !send(&mut socket, reply).await {
            return;
        }
    }
}

/// Rejects a subscription while the market is closed, as Deriv does.
/// Otherwise pushes the current bar's first `candles` reply and one `ohlc`
/// update, then either moves the clock and closes, for the first stream of
/// a reconnect scenario, or stays open until the client leaves.
async fn stream(mut socket: WebSocket, mock: Arc<MockDeriv>, request: Value) {
    assert_eq!(request["ticks_history"], "frxEURGBP");
    mock.subscriptions.fetch_add(1, Ordering::SeqCst);
    let now = mock.now_ms();
    if !open_at(now) {
        mock.closed_replies.fetch_add(1, Ordering::SeqCst);
        let closed = json!({"echo_req": request, "msg_type": "ticks_history",
            "error": {"code": "MarketIsClosed", "message": "This market is presently closed."}});
        send(&mut socket, closed.to_string()).await;
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, ServerMessage::Close(_)) {
                break;
            }
        }
        return;
    }
    let start = now / MINUTE * 60;
    let first = json!({"candles": [row(start)], "echo_req": request, "msg_type": "candles"});
    let push = json!({"echo_req": request, "msg_type": "ohlc", "ohlc": {
        "open_time": start, "epoch": now / 1_000 + 1, "granularity": 60, "symbol": "frxEURGBP",
        "open": "1.10531", "high": "1.10560", "low": "1.10500", "close": "1.10540"}});
    for frame in [first, push] {
        if !send(&mut socket, frame.to_string()).await {
            return;
        }
    }
    let close_at = mock.close_first_at.swap(0, Ordering::SeqCst);
    if close_at > 0 {
        // A ping answered proves the client has read both pushes before the
        // clock moves on.
        let ping = vec![7, 7];
        socket
            .send(ServerMessage::Ping(ping.clone().into()))
            .await
            .unwrap();
        while let Some(Ok(frame)) = socket.recv().await {
            if frame == ServerMessage::Pong(ping.clone().into()) {
                break;
            }
        }
        mock.now.store(close_at, Ordering::SeqCst);
        let _ = socket.send(ServerMessage::Close(None)).await;
        return;
    }
    while let Some(Ok(message)) = socket.recv().await {
        match message {
            ServerMessage::Close(_) => break,
            ServerMessage::Text(raw) if raw.as_str().contains("ping") => {
                send(
                    &mut socket,
                    json!({"msg_type": "ping", "ping": "pong"}).to_string(),
                )
                .await;
            }
            _ => {}
        }
    }
}

/// Running mock endpoint and the market reading it through a router.
struct Harness {
    /// Shared clock, switches and counters.
    mock: Arc<MockDeriv>,
    /// Router serving Deriv spot.
    routes: Arc<MarketRouter>,
    /// Market application under test.
    market: Market,
    /// Mock endpoint task.
    server: JoinHandle<()>,
}

impl Drop for Harness {
    /// Stops the mock endpoint.
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Wires the Deriv adapter, checking the clock every ten milliseconds
/// while a market is closed, to a local mock at `now`.
async fn setup(now: u64) -> Harness {
    let mock = Arc::new(MockDeriv {
        now: AtomicU64::new(now),
        ..MockDeriv::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/ws/public", get(upgrade))
        .with_state(mock.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let clock: Arc<dyn Clock> = mock.clone();
    let deriv = Deriv::new(
        DerivEndpoints {
            ws: format!("ws://{addr}/ws/public"),
        },
        clock.clone(),
    )
    .unwrap()
    .with_reopen_check(Duration::from_millis(10));
    let routes =
        Arc::new(MarketRouter::new().route(Venue::Deriv, MarketType::Spot, Arc::new(deriv)));
    let market = Market::new(routes.clone(), clock);
    Harness {
        mock,
        routes,
        market,
        server,
    }
}

/// Returns the one-minute `frxEURGBP` series.
fn eurgbp() -> Series {
    Series {
        instrument: "deriv:spot:frxEURGBP".parse().unwrap(),
        timeframe: Timeframe::Minute,
    }
}

/// Reads the next stream event or fails the test after five seconds.
async fn next(stream: &mut CandleStream) -> Result<Candle, MarketError> {
    timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("stream event within five seconds")
        .expect("stream stays open")
}

/// Declares the hours outside the trading times closed, through the router.
#[tokio::test]
async fn declares_the_weekend_closed() {
    let harness = setup(SATURDAY).await;
    let series = eurgbp();
    let from = FRIDAY_CLOSE - HOUR;
    let to = SUNDAY_OPEN + HOUR;
    let closed = harness
        .routes
        .closed_spans(&series, from, to)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(closed, [(FRIDAY_CLOSE, SUNDAY_OPEN)]);
    let synthetic = Series {
        instrument: "deriv:spot:R_100".parse().unwrap(),
        timeframe: Timeframe::Minute,
    };
    let always = harness
        .routes
        .closed_spans(&synthetic, from, to)
        .unwrap()
        .await
        .unwrap();
    assert!(always.is_empty(), "{always:?}");
    // Friday, Saturday and Sunday, each read once.
    assert_eq!(harness.mock.schedule_requests.load(Ordering::SeqCst), 3);
}

/// Opens a stream on a Saturday: the empty repair is proven closed, the
/// rejected subscription waits without errors or retries, and live bars
/// flow once the market opens on Sunday evening.
#[tokio::test]
async fn stream_opened_on_a_weekend_waits_for_the_open() {
    let harness = setup(SATURDAY).await;
    let mut stream = harness.market.subscribe(eurgbp()).unwrap();
    let quiet = timeout(Duration::from_millis(500), stream.next()).await;
    assert!(quiet.is_err(), "unexpected event while closed: {quiet:?}");
    let mock = &harness.mock;
    assert_eq!(mock.subscriptions.load(Ordering::SeqCst), 1);
    assert_eq!(mock.closed_replies.load(Ordering::SeqCst), 1);
    assert_eq!(mock.history_requests.load(Ordering::SeqCst), 1);

    mock.now.store(SUNDAY_OPEN + 30_000, Ordering::SeqCst);
    let snapshot = next(&mut stream).await.unwrap();
    assert_eq!(snapshot.start_ms, SUNDAY_OPEN);
    assert_eq!(snapshot.source.to_string(), "deriv.ws");
    assert!(!snapshot.is_final);
    let update = next(&mut stream).await.unwrap();
    assert_eq!(update.close.to_string(), "1.1054");
    assert_eq!(mock.subscriptions.load(Ordering::SeqCst), 2);
    assert_eq!(mock.history_requests.load(Ordering::SeqCst), 1);
}

/// Reconnects over the weekend close: Friday's last bars are repaired, the
/// closed hours are accepted without bars, and the stream resumes on Sunday.
#[tokio::test]
async fn stream_repairs_across_the_weekend_close() {
    let harness = setup(FRIDAY_LATE).await;
    let mock = &harness.mock;
    mock.close_first_at.store(SATURDAY, Ordering::SeqCst);
    let mut stream = harness.market.subscribe(eurgbp()).unwrap();
    let repaired = next(&mut stream).await.unwrap();
    assert_eq!(repaired.start_ms, FRIDAY_CLOSE - 3 * MINUTE);
    assert!(repaired.is_final);
    let live = next(&mut stream).await.unwrap();
    assert_eq!(live.start_ms, FRIDAY_CLOSE - 2 * MINUTE);
    assert_eq!(live.source.to_string(), "deriv.ws");
    next(&mut stream).await.unwrap();
    assert!(matches!(
        next(&mut stream).await,
        Err(MarketError::Disconnected)
    ));
    for start in [FRIDAY_CLOSE - 2 * MINUTE, FRIDAY_CLOSE - MINUTE] {
        let closed = next(&mut stream).await.unwrap();
        assert_eq!(closed.start_ms, start);
        assert!(closed.is_final);
        assert_eq!(closed.source.to_string(), "deriv.rest");
    }
    let quiet = timeout(Duration::from_millis(500), stream.next()).await;
    assert!(quiet.is_err(), "unexpected event while closed: {quiet:?}");
    assert_eq!(mock.closed_replies.load(Ordering::SeqCst), 1);
    assert_eq!(mock.history_requests.load(Ordering::SeqCst), 2);

    mock.now.store(SUNDAY_OPEN + 30_000, Ordering::SeqCst);
    let resumed = next(&mut stream).await.unwrap();
    assert_eq!(resumed.start_ms, SUNDAY_OPEN);
    assert_eq!(resumed.source.to_string(), "deriv.ws");
    assert_eq!(mock.subscriptions.load(Ordering::SeqCst), 3);
    assert_eq!(mock.history_requests.load(Ordering::SeqCst), 2);
}

/// Keeps a bar missing in trading hours a gap: recovery reports it and
/// retries instead of accepting it as quiet.
#[tokio::test]
async fn missing_bar_in_trading_hours_stays_a_gap() {
    let harness = setup(WEDNESDAY).await;
    let mock = &harness.mock;
    mock.missing_ms
        .store(WEDNESDAY / MINUTE * MINUTE - MINUTE, Ordering::SeqCst);
    let mut stream = harness.market.subscribe(eurgbp()).unwrap();
    for _ in 0..2 {
        assert!(matches!(
            next(&mut stream).await,
            Err(MarketError::Unavailable)
        ));
    }
    assert!(mock.history_requests.load(Ordering::SeqCst) >= 2);
    assert_eq!(mock.closed_replies.load(Ordering::SeqCst), 0);

    mock.missing_ms.store(0, Ordering::SeqCst);
    let repaired = next(&mut stream).await.unwrap();
    assert_eq!(repaired.start_ms, WEDNESDAY / MINUTE * MINUTE - MINUTE);
    assert!(repaired.is_final);
    let live = next(&mut stream).await.unwrap();
    assert_eq!(live.start_ms, WEDNESDAY / MINUTE * MINUTE);
}
