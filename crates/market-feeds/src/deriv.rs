// SPDX-License-Identifier: MIT
//! Deriv public reference-quote candles, written from Deriv's API reference.
//!
//! Joseph IDs are `deriv:spot:{underlying_symbol}`, such as
//! `deriv:spot:frxEURGBP` or `deriv:spot:R_100`. Deriv publishes indicative
//! reference quotes for FX, commodities, indices and synthetic indices. They
//! are not exchange trades and Deriv reports no traded volume, so every
//! candle carries a zero `base_volume`, no turnover and no trade count, and
//! the adapter reports [`Volume::Missing`]. Each Deriv symbol is its own
//! instrument and never stands in for another venue's market.
//!
//! The public WebSocket needs no authentication. History is a
//! request/response `ticks_history` call with `style: "candles"` sent over a
//! small pool of reused connections and labelled `deriv.rest`, because the
//! v1 source labels name only REST and pushed streams. Live bars come from a
//! separate `ticks_history` subscription whose `ohlc` pushes are labelled
//! `deriv.ws`. Pushes carry no closed-bar flag: a bar becomes final when the
//! first update of a later bar arrives or its end has passed at receipt.
//! Quiet and closed intervals have no candle; none is synthesized.
//!
//! Deriv's `trading_times` call publishes each symbol's opening hours per UTC
//! day. The adapter declares the hours outside them as closed spans, so
//! stream recovery accepts a weekend without bars while a missing bar in
//! trading hours stays a gap. A subscription the venue rejects with
//! `MarketIsClosed` waits quietly for the next opening those hours name and
//! subscribes again, instead of failing and being retried.
//! [Ticks history](https://developers.deriv.com/docs/data/ticks-history/)
//! · [Trading times](https://developers.deriv.com/llms/trading-times.md)
//! · [Public WebSocket](https://developers.deriv.com/docs/options/ws-public/)
//! · [Errors](https://developers.deriv.com/llms/errors.md)
//! · [Limits](https://developers.deriv.com/docs/limits/)

use crate::{
    http::{MAX_RESPONSE_BYTES, REQUEST_TIMEOUT},
    normalize::{
        Ohlcv, Receipt, candle, exact_decimal, number_decimal, page_backward, rest_final,
        seconds_to_ms,
    },
    ws,
};
use futures_util::{SinkExt, StreamExt, future::BoxFuture};
use jiff::{Timestamp, tz::TimeZone};
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError,
    Series, Span, Volume,
    coverage::{clip_spans, merge_spans, subtract_spans},
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::Semaphore,
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Error as WsError, Message, protocol::WebSocketConfig},
};

/// Largest number of candles requested in one `ticks_history` call.
const PAGE: u64 = 5_000;
/// Most history connections open at once, which also bounds concurrent requests.
const MAX_CONNECTIONS: usize = 3;
/// Longest time an idle history connection is kept for reuse.
const IDLE_REUSE: Duration = Duration::from_secs(30);
/// Application heartbeat documented by Deriv's `ping` call.
const PING: &str = r#"{"ping":1}"#;
/// Period between heartbeats on the live subscription.
const PING_EVERY: Duration = Duration::from_secs(30);
/// Longest silence tolerated on the live subscription, heartbeat replies included.
const IDLE: Duration = Duration::from_secs(75);
/// One UTC day in milliseconds; `trading_times` publishes hours per UTC day.
const DAY_MS: u64 = 86_400_000;
/// Newest UTC days of one window whose trading times are read; older
/// missing bars of a longer window stay gaps.
const SCHEDULE_DAYS: u64 = 8;
/// UTC days, from today, searched for the next opening of a closed market.
const REOPEN_HORIZON_DAYS: u64 = 8;
/// Most UTC days of trading times kept.
const SCHEDULE_CACHE: usize = 16;
/// How long the trading times of a day that has not ended are reused.
const SCHEDULE_TTL: Duration = Duration::from_secs(15 * 60);
/// Shortest wait before subscribing again to a market reported closed.
const MIN_CLOSED_WAIT_MS: u64 = 60_000;
/// Wait before subscribing again when the trading times name no opening.
const UNKNOWN_REOPEN_MS: u64 = 15 * 60_000;
/// Default longest sleep between clock reads while a stream waits for its
/// market to open.
const REOPEN_CHECK: Duration = Duration::from_secs(60);
/// History provenance label.
const REST: Source = Source::new(Venue::Deriv, Transport::Rest);
/// Stream provenance label.
const WS: Source = Source::new(Venue::Deriv, Transport::WebSocket);
/// Candle granularities that fall on the shared UTC grid. Deriv's 120
/// second candles have no v1 timeframe; its 600 second candles are `10m`,
/// which the venue publishes natively, as Python's `_GRANULARITY` lists it.
const TIMEFRAMES: &[Timeframe] = &[
    Timeframe::Minute,
    Timeframe::ThreeMinutes,
    Timeframe::FiveMinutes,
    Timeframe::TenMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::ThirtyMinutes,
    Timeframe::Hour,
    Timeframe::TwoHours,
    Timeframe::FourHours,
    Timeframe::EightHours,
    Timeframe::Day,
];

/// Deriv public WebSocket endpoint.
pub struct DerivEndpoints {
    /// Public `ws://` or `wss://` URL serving unauthenticated market data.
    pub ws: String,
}

impl Default for DerivEndpoints {
    /// Uses the public endpoint, which requires no credentials or app ID.
    fn default() -> Self {
        Self {
            ws: "wss://api.derivws.com/trading/v1/options/ws/public".into(),
        }
    }
}

/// Converts Deriv candle history and `ohlc` pushes to Joseph candles.
pub struct Deriv {
    /// Reused request/response connections for history and trading times.
    pool: Arc<Pool>,
    /// Cached opening hours of every symbol, shared with live streams.
    schedule: Arc<Schedule>,
    /// Configured endpoint.
    endpoints: DerivEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Longest sleep between clock reads while a stream waits for its
    /// market to open.
    reopen_check: Duration,
}

/// Returns the Deriv underlying symbol of `instrument`. Returns
/// InvalidRequest for other venues, market types or symbol syntax.
pub(crate) fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let invalid = MarketError::InvalidRequest("invalid Deriv market ID");
    if instrument.venue() != Venue::Deriv || instrument.market_type() != MarketType::Spot {
        return Err(invalid);
    }
    let symbol = instrument.venue_market_id();
    // Deriv documents the symbol pattern `^\w{2,30}$`.
    if !(2..=30).contains(&symbol.len())
        || !symbol
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(invalid);
    }
    Ok(symbol)
}

/// Returns Deriv's candle granularity in seconds for `timeframe`, if any.
fn granularity(timeframe: Timeframe) -> Option<u64> {
    Some(match timeframe {
        Timeframe::Minute => 60,
        Timeframe::ThreeMinutes => 180,
        Timeframe::FiveMinutes => 300,
        Timeframe::TenMinutes => 600,
        Timeframe::FifteenMinutes => 900,
        Timeframe::ThirtyMinutes => 1_800,
        Timeframe::Hour => 3_600,
        Timeframe::TwoHours => 7_200,
        Timeframe::FourHours => 14_400,
        Timeframe::EightHours => 28_800,
        Timeframe::Day => 86_400,
        _ => return None,
    })
}

/// Returns the granularity for a validated `series`.
fn series_granularity(series: &Series) -> Result<u64, MarketError> {
    granularity(series.timeframe).ok_or(MarketError::InvalidRequest(
        "timeframe is not offered by the venue",
    ))
}

impl Deriv {
    /// Builds an adapter for `endpoints` that timestamps data using `clock`.
    /// Connections open lazily, so construction never fails today; the
    /// Result matches the other venue constructors.
    pub fn new(endpoints: DerivEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        let pool = Arc::new(Pool::new(endpoints.ws.clone()));
        Ok(Self {
            schedule: Arc::new(Schedule::new(pool.clone())),
            pool,
            endpoints,
            clock,
            reopen_check: REOPEN_CHECK,
        })
    }

    /// Returns the adapter with streams that, while waiting for a closed
    /// market to open, read the clock at least every `period`. The default
    /// is one minute; a shorter period suits clocks that jump, as in tests.
    pub fn with_reopen_check(mut self, period: Duration) -> Self {
        self.reopen_check = period;
        self
    }

    /// Requests up to `bars` candles of `series` opening in `[start, end)`.
    async fn page(
        &self,
        series: &Series,
        start: u64,
        end: u64,
        bars: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let request = json!({
            "ticks_history": symbol(&series.instrument)?,
            "style": "candles",
            "granularity": series_granularity(series)?,
            "start": start / 1_000,
            // `end` is an inclusive epoch-second boundary sent as a string.
            "end": ((end - 1) / 1_000).to_string(),
            "count": bars,
        });
        let reply = self.pool.request(request).await?;
        let mut candles = parse_history(&reply, series, self.clock.now_ms())?;
        candles.retain(|bar| (start..end).contains(&bar.start_ms));
        let excess = candles.len().saturating_sub(bars as usize);
        candles.drain(..excess);
        Ok(candles)
    }

    /// Pages `window` backwards in requests of at most 5,000 candles.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        page_backward(&window, PAGE, |start, end, bars| {
            self.page(series, start, end, bars)
        })
        .await
    }

    /// Subscribes to the candle stream of `series` on its own connection.
    /// While the venue reports the market closed, the stream yields nothing:
    /// it closes the connection, waits for the next opening in the trading
    /// times, or a quarter hour when they name none, and subscribes again.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        let native = symbol(&series.instrument)?.to_owned();
        let subscribe = json!({
            "ticks_history": native,
            "style": "candles",
            "granularity": series_granularity(&series)?,
            "end": "latest",
            "count": 1,
            "subscribe": 1,
        })
        .to_string();
        let url = self.endpoints.ws.clone();
        let mut frames = ws::open(subscription(&url, &subscribe)).await?;
        let clock = self.clock.clone();
        let schedule = self.schedule.clone();
        let check = self.reopen_check;
        Ok(Box::pin(async_stream::try_stream! {
            let mut closer = Closer::default();
            loop {
                let mut closed = false;
                while let Some(frame) = frames.next().await {
                    let now = clock.now_ms();
                    match parse_frame(&frame?, &series, now)? {
                        Push::Candles(candles) => {
                            for candle in closer.apply(candles, now) {
                                yield candle;
                            }
                        }
                        Push::MarketClosed => {
                            closed = true;
                            break;
                        }
                    }
                }
                if !closed {
                    break;
                }
                drop(frames);
                let now = clock.now_ms();
                let opens = schedule
                    .next_open(&native, now)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(now.saturating_add(UNKNOWN_REOPEN_MS));
                let deadline = opens.max(now.saturating_add(MIN_CLOSED_WAIT_MS));
                wait_until(clock.as_ref(), deadline, check).await;
                frames = ws::open(subscription(&url, &subscribe)).await?;
            }
        }))
    }
}

/// Returns the live channel at `url` that sends the `subscribe` request.
fn subscription(url: &str, subscribe: &str) -> ws::Channel {
    ws::Channel {
        url: url.to_owned(),
        subscribe: Some(subscribe.to_owned()),
        keepalive: Some((PING, PING_EVERY)),
        idle: IDLE,
    }
}

/// Sleeps until `clock` reads at least `deadline_ms`, reading it again at
/// least every `check` so a clock that jumps ends the wait promptly.
async fn wait_until(clock: &dyn Clock, deadline_ms: u64, check: Duration) {
    loop {
        let now = clock.now_ms();
        if now >= deadline_ms {
            return;
        }
        tokio::time::sleep(Duration::from_millis(deadline_ms - now).min(check)).await;
    }
}

impl MarketDataPort for Deriv {
    /// Serves Deriv underlying symbols at grid-aligned granularities.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        symbol(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: PAGE,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Reports that Deriv reference quotes carry no exchange volume.
    fn volume(&self, instrument: &Instrument) -> Result<Volume, MarketError> {
        symbol(instrument)?;
        Ok(Volume::Missing)
    }

    /// Reports live request/response provenance for Deriv history.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, REST)
    }

    /// Returns candle history for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(self.fetch(window))
    }

    /// Opens and returns the `ohlc` subscription for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }

    /// Returns the hours of `[from_ms, to_ms)` outside the symbol's trading
    /// times, read for the newest eight UTC days of the window. A day whose
    /// trading times omit the symbol declares nothing.
    fn closed_spans(
        &self,
        series: &Series,
        from_ms: u64,
        to_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Vec<Span>, MarketError>>> {
        let native = symbol(&series.instrument).map(str::to_owned);
        Some(Box::pin(async move {
            self.schedule
                .closed_spans(&native?, from_ms, to_ms, self.clock.now_ms())
                .await
        }))
    }
}

/// Opening hours of every symbol on one UTC day.
struct Day {
    /// Disjoint ascending open spans by underlying symbol; a symbol closed
    /// all day maps to none, and one with unreadable hours is absent.
    hours: Arc<HashMap<String, Vec<Span>>>,
    /// When the hours were read.
    fetched: Instant,
}

/// Cache of Deriv's `trading_times` per UTC day, read over the history pool.
struct Schedule {
    /// Connections shared with history requests.
    pool: Arc<Pool>,
    /// Hours by UTC day number since the epoch.
    days: Mutex<HashMap<u64, Day>>,
}

impl Schedule {
    /// Creates an empty schedule reading over `pool`.
    fn new(pool: Arc<Pool>) -> Self {
        Self {
            pool,
            days: Mutex::default(),
        }
    }

    /// Returns the opening hours of UTC day number `day` at `now_ms`. An
    /// ended day is read once; the hours of today or a later day are read
    /// again after `SCHEDULE_TTL`, since the venue may announce closures.
    async fn hours(
        &self,
        day: u64,
        now_ms: u64,
    ) -> Result<Arc<HashMap<String, Vec<Span>>>, MarketError> {
        let ended = (day + 1).saturating_mul(DAY_MS) <= now_ms;
        if let Some(cached) = self
            .days
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&day)
            .filter(|cached| ended || cached.fetched.elapsed() < SCHEDULE_TTL)
        {
            return Ok(cached.hours.clone());
        }
        let reply = self
            .pool
            .request(json!({"trading_times": utc_date(day)?}))
            .await?;
        let hours = Arc::new(parse_trading_times(&reply, day * DAY_MS)?);
        let mut days = self.days.lock().unwrap_or_else(PoisonError::into_inner);
        days.insert(
            day,
            Day {
                hours: hours.clone(),
                fetched: Instant::now(),
            },
        );
        if days.len() > SCHEDULE_CACHE
            && let Some(oldest) = days
                .iter()
                .min_by_key(|(_, cached)| cached.fetched)
                .map(|(key, _)| *key)
        {
            days.remove(&oldest);
        }
        Ok(hours)
    }

    /// Returns the spans of `[from_ms, to_ms)` outside the trading hours of
    /// `native` at `now_ms`, read for the newest `SCHEDULE_DAYS` UTC days.
    async fn closed_spans(
        &self,
        native: &str,
        from_ms: u64,
        to_ms: u64,
        now_ms: u64,
    ) -> Result<Vec<Span>, MarketError> {
        if from_ms >= to_ms {
            return Ok(Vec::new());
        }
        let last = (to_ms - 1) / DAY_MS;
        let first = (from_ms / DAY_MS).max(last.saturating_sub(SCHEDULE_DAYS - 1));
        let mut closed = Vec::new();
        for day in first..=last {
            if let Some(open) = self.hours(day, now_ms).await?.get(native) {
                let whole = (day * DAY_MS, (day + 1) * DAY_MS);
                closed.extend(subtract_spans([whole], open.iter().copied()));
            }
        }
        Ok(clip_spans(&merge_spans(closed), from_ms, to_ms))
    }

    /// Returns when `native` next trades at or after `now_ms`, searching
    /// `REOPEN_HORIZON_DAYS` UTC days, or None when the trading times omit
    /// the symbol or name no opening in that horizon.
    async fn next_open(&self, native: &str, now_ms: u64) -> Result<Option<u64>, MarketError> {
        let today = now_ms / DAY_MS;
        for day in today..today + REOPEN_HORIZON_DAYS {
            let hours = self.hours(day, now_ms).await?;
            let Some(open) = hours.get(native) else {
                return Ok(None);
            };
            if let Some(&(from, _)) = open.iter().find(|&&(_, to)| to > now_ms) {
                return Ok(Some(from.max(now_ms)));
            }
        }
        Ok(None)
    }
}

/// Returns the `yyyy-mm-dd` date of UTC day number `day`.
fn utc_date(day: u64) -> Result<String, MarketError> {
    let seconds = i64::try_from(day * (DAY_MS / 1_000)).map_err(|_| MarketError::Unavailable)?;
    let start = Timestamp::from_second(seconds).map_err(|_| MarketError::Unavailable)?;
    Ok(start.to_zoned(TimeZone::UTC).date().to_string())
}

/// One WebSocket connection to the public endpoint.
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A pooled connection waiting for its next request.
struct IdleSocket {
    /// Open connection.
    socket: Socket,
    /// When the connection finished its last request.
    since: Instant,
}

/// Why one request on a connection failed.
enum Failure {
    /// The connection broke before a reply; a reused one may be stale.
    Transport,
    /// The venue answered, or the request timed out, with this error.
    Market(MarketError),
}

/// Bounded pool of reusable request/response connections. At most
/// `MAX_CONNECTIONS` requests run at once, each on its own connection;
/// a connection returns to the pool after a complete reply and is dropped
/// after a transport error, a timeout or `IDLE_REUSE` of inactivity.
pub(crate) struct Pool {
    /// Public WebSocket URL.
    url: String,
    /// Connections free for reuse, most recently used last.
    idle: Mutex<Vec<IdleSocket>>,
    /// Permits bounding concurrent requests and therefore open connections.
    permits: Semaphore,
    /// Next `req_id`, unique for the pool's lifetime.
    next_id: AtomicU64,
}

impl Pool {
    /// Creates an empty pool for `url`.
    pub(crate) fn new(url: String) -> Self {
        Self {
            url,
            idle: Mutex::new(Vec::new()),
            permits: Semaphore::new(MAX_CONNECTIONS),
            next_id: AtomicU64::new(1),
        }
    }

    /// Sends the JSON object `request` with a fresh `req_id` and returns the
    /// raw reply text carrying that ID. A reused connection that turns out
    /// to be closed is replaced once by a new connection. Returns
    /// RateLimited for a throttled handshake and Unavailable for transport
    /// failures or a timeout.
    pub(crate) async fn request(&self, mut request: Value) -> Result<String, MarketError> {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| MarketError::Unavailable)?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        request["req_id"] = id.into();
        let text = request.to_string();
        if let Some(socket) = self.take_idle() {
            match self.exchange(socket, &text, id).await {
                Ok(reply) => return Ok(reply),
                Err(Failure::Market(err)) => return Err(err),
                Err(Failure::Transport) => {}
            }
        }
        let socket = connect(&self.url).await?;
        self.exchange(socket, &text, id)
            .await
            .map_err(|failure| match failure {
                Failure::Market(err) => err,
                Failure::Transport => MarketError::Unavailable,
            })
    }

    /// Returns the most recently used idle connection that is still fresh,
    /// dropping expired ones.
    fn take_idle(&self) -> Option<Socket> {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        idle.retain(|entry| entry.since.elapsed() < IDLE_REUSE);
        idle.pop().map(|entry| entry.socket)
    }

    /// Sends `text` on `socket` and waits up to the request timeout for the
    /// text reply with `req_id` `id`, then returns the socket to the pool.
    async fn exchange(&self, mut socket: Socket, text: &str, id: u64) -> Result<String, Failure> {
        let reply = timeout(REQUEST_TIMEOUT, async {
            socket
                .send(Message::text(text))
                .await
                .map_err(|_| Failure::Transport)?;
            loop {
                match socket.next().await {
                    Some(Ok(Message::Text(raw))) => {
                        if reply_id(raw.as_str()) == Some(id) {
                            return Ok(raw.as_str().to_owned());
                        }
                    }
                    Some(Ok(Message::Ping(_))) => {
                        // Tungstenite queued the pong; flush it while waiting.
                        socket.flush().await.map_err(|_| Failure::Transport)?;
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        return Err(Failure::Transport);
                    }
                    Some(Ok(_)) => {}
                }
            }
        })
        .await
        .map_err(|_| Failure::Market(MarketError::Unavailable))??;
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        if idle.len() < MAX_CONNECTIONS {
            idle.push(IdleSocket {
                socket,
                since: Instant::now(),
            });
        }
        Ok(reply)
    }
}

/// Opens a history connection to `url` with a reply-sized message limit.
/// A throttled handshake (HTTP 429 or 418) returns RateLimited and other
/// failures return Unavailable.
async fn connect(url: &str) -> Result<Socket, MarketError> {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_RESPONSE_BYTES))
        .max_frame_size(Some(MAX_RESPONSE_BYTES));
    let (socket, _) = timeout(
        REQUEST_TIMEOUT,
        connect_async_with_config(url, Some(config), false),
    )
    .await
    .map_err(|_| MarketError::Unavailable)?
    .map_err(|err| {
        if let WsError::Http(ref response) = err
            && matches!(response.status().as_u16(), 418 | 429)
        {
            return MarketError::RateLimited;
        }
        MarketError::Unavailable
    })?;
    Ok(socket)
}

/// Returns the `req_id` of the JSON reply `raw`, if it has one.
fn reply_id(raw: &str) -> Option<u64> {
    /// Correlation field of a reply.
    #[derive(Deserialize)]
    struct Correlated {
        /// Request ID echoed by Deriv.
        req_id: Option<u64>,
    }
    serde_json::from_str::<Correlated>(raw).ok()?.req_id
}

/// Deriv response envelope for history, pushes and errors.
#[derive(Deserialize)]
struct Reply {
    /// `candles`, `ohlc`, `ping` or the type of the failed call.
    msg_type: Option<String>,
    /// Error object of a rejected call.
    error: Option<ApiError>,
    /// Candles of a history reply or the subscription's first reply.
    candles: Option<Vec<Row>>,
    /// One pushed candle update.
    ohlc: Option<Ohlc>,
}

/// Deriv WebSocket error object.
#[derive(Deserialize)]
struct ApiError {
    /// Machine-readable error code, such as `RateLimit`.
    code: String,
}

/// One history candle. Prices are JSON numbers.
#[derive(Deserialize)]
struct Row {
    /// Opening time in UTC epoch seconds.
    epoch: u64,
    /// Opening price.
    open: Value,
    /// Highest price.
    high: Value,
    /// Lowest price.
    low: Value,
    /// Closing or latest price.
    close: Value,
}

/// One `ohlc` push. Prices arrive as decimal strings or JSON numbers.
#[derive(Deserialize)]
struct Ohlc {
    /// Bar opening time in UTC epoch seconds.
    open_time: u64,
    /// Time of the latest quote in UTC epoch seconds.
    epoch: u64,
    /// Bar width in seconds.
    granularity: u64,
    /// Underlying symbol.
    symbol: String,
    /// Opening price.
    open: Value,
    /// Highest price.
    high: Value,
    /// Lowest price.
    low: Value,
    /// Latest price.
    close: Value,
}

/// Maps a Deriv error `code`: throttles return RateLimited, rejected
/// symbols or parameters return InvalidRequest and anything else returns
/// Unavailable.
pub(crate) fn venue_error(code: &str) -> MarketError {
    match code {
        "RateLimit" => MarketError::RateLimited,
        "InvalidSymbol" | "InputValidationFailed" | "ValidationError" | "NotFound" => {
            MarketError::InvalidRequest("instrument is not listed by the venue")
        }
        _ => MarketError::Unavailable,
    }
}

/// Parses a Deriv price written as a decimal string or a JSON number.
pub(crate) fn price(raw: &Value) -> Result<Decimal, MarketError> {
    match raw {
        Value::String(text) => exact_decimal(text),
        Value::Number(number) => number_decimal(number),
        _ => Err(MarketError::Unavailable),
    }
}

/// Converts the OHLC quotes of one bar opening at `start_s` UTC seconds to
/// a `series` candle with zero volume and `receipt` metadata.
fn quote_candle(
    series: &Series,
    start_s: u64,
    prices: [&Value; 4],
    receipt: Receipt,
) -> Result<Candle, MarketError> {
    let [open, high, low, close] = prices;
    candle(
        series,
        Ohlcv {
            start_ms: seconds_to_ms(start_s)?,
            end_ms: None,
            open: price(open)?,
            high: price(high)?,
            low: price(low)?,
            close: price(close)?,
            base_volume: Decimal::ZERO,
            quote_turnover: None,
            trade_count: None,
        },
        receipt,
    )
}

/// Parses a `ticks_history` candles reply `raw` for `series` at receipt
/// time `now_ms` into ascending candles. `RateLimit` returns RateLimited,
/// a rejected symbol returns InvalidRequest, `MarketIsClosed` returns no
/// candles and malformed data return Unavailable.
pub(crate) fn parse_history(
    raw: &str,
    series: &Series,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let reply: Reply = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if let Some(error) = reply.error {
        if error.code == "MarketIsClosed" {
            return Ok(Vec::new());
        }
        return Err(venue_error(&error.code));
    }
    if reply.msg_type.as_deref() != Some("candles") {
        return Err(MarketError::Unavailable);
    }
    let mut candles = rows(
        reply.candles.unwrap_or_default(),
        series,
        REST,
        |end_ms| rest_final(end_ms, now_ms),
        now_ms,
    )?;
    candles.sort_by_key(|bar| bar.start_ms);
    if candles
        .windows(2)
        .any(|pair| pair[0].start_ms == pair[1].start_ms)
    {
        return Err(MarketError::Unavailable);
    }
    Ok(candles)
}

/// Converts history `rows` of `series` with provenance `source`, receipt
/// time `now_ms` and a finality rule `is_final` applied to each bar's end.
fn rows(
    rows: Vec<Row>,
    series: &Series,
    source: Source,
    is_final: impl Fn(u64) -> bool,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    rows.into_iter()
        .map(|row| {
            let start_ms = seconds_to_ms(row.epoch)?;
            let end_ms = series
                .timeframe
                .end_of(start_ms)
                .ok_or(MarketError::Unavailable)?;
            quote_candle(
                series,
                row.epoch,
                [&row.open, &row.high, &row.low, &row.close],
                Receipt {
                    source,
                    feed_state: FeedState::Live,
                    received_at_ms: now_ms,
                    event_ts_ms: None,
                    is_final: is_final(end_ms),
                },
            )
        })
        .collect()
}

/// `trading_times` reply: markets, their submarkets and their symbols.
#[derive(Deserialize)]
struct TradingTimesReply {
    /// `trading_times`, or the type of the failed call.
    msg_type: Option<String>,
    /// Error object of a rejected call.
    error: Option<ApiError>,
    /// Hours of every market on the requested day.
    trading_times: Option<TradingTimes>,
}

/// Market hierarchy of one `trading_times` reply.
#[derive(Deserialize)]
struct TradingTimes {
    /// Every market, such as Forex or Derived.
    markets: Vec<TradingMarket>,
}

/// One market of a `trading_times` reply.
#[derive(Deserialize)]
struct TradingMarket {
    /// Submarkets of the market; absent when it lists none.
    #[serde(default)]
    submarkets: Vec<TradingSubmarket>,
}

/// One submarket of a `trading_times` reply.
#[derive(Deserialize)]
struct TradingSubmarket {
    /// Symbols of the submarket.
    symbols: Vec<TradingSymbol>,
}

/// Trading hours of one symbol on the requested day.
#[derive(Deserialize)]
struct TradingSymbol {
    /// Underlying symbol, such as `frxEURGBP`.
    underlying_symbol: String,
    /// Opening and closing times; absent when not published.
    times: Option<TradingHours>,
}

/// Opening and closing times of one symbol in UTC `HH:MM:SS`, pairwise, or
/// `--` when the market is closed all day.
#[derive(Deserialize)]
struct TradingHours {
    /// Opening times.
    #[serde(default)]
    open: Vec<String>,
    /// Closing times; `23:59:59` closes at the end of the day.
    #[serde(default)]
    close: Vec<String>,
}

/// Returns the seconds after midnight of the UTC time `text` in `HH:MM:SS`,
/// with `23:59:59` as the end of the day, or None for any other text.
fn day_seconds(text: &str) -> Option<u64> {
    let mut parts = text.split(':').map(|part| {
        (part.len() == 2)
            .then(|| part.parse::<u64>().ok())
            .flatten()
    });
    let (hours, minutes, seconds) = (parts.next()??, parts.next()??, parts.next()??);
    if parts.next().is_some() || hours > 23 || minutes > 59 || seconds > 59 {
        return None;
    }
    let total = hours * 3_600 + minutes * 60 + seconds;
    Some(if total == 86_399 { 86_400 } else { total })
}

/// Converts the `times` of one symbol on the UTC day starting at `day_ms`
/// to disjoint ascending open spans: none when the day is closed (`--`),
/// or None when the times are missing, unpaired or unreadable.
fn open_spans(times: &TradingHours, day_ms: u64) -> Option<Vec<Span>> {
    let closed = |values: &[String]| values.iter().any(|value| value == "--");
    if closed(&times.open) || closed(&times.close) {
        return Some(Vec::new());
    }
    if times.open.is_empty() || times.open.len() != times.close.len() {
        return None;
    }
    let mut spans = Vec::with_capacity(times.open.len());
    for (open, close) in times.open.iter().zip(&times.close) {
        let (open, close) = (day_seconds(open)?, day_seconds(close)?);
        if close <= open {
            return None;
        }
        spans.push((day_ms + open * 1_000, day_ms + close * 1_000));
    }
    Some(merge_spans(spans))
}

/// Parses a `trading_times` reply `raw` for the UTC day starting at
/// `day_ms` into open spans by underlying symbol, skipping symbols with
/// unreadable hours. `RateLimit` returns RateLimited; any other error or
/// malformed reply returns Unavailable, so a stream retries rather than
/// treating the request as invalid.
pub(crate) fn parse_trading_times(
    raw: &str,
    day_ms: u64,
) -> Result<HashMap<String, Vec<Span>>, MarketError> {
    let reply: TradingTimesReply =
        serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if let Some(error) = reply.error {
        return Err(match error.code.as_str() {
            "RateLimit" => MarketError::RateLimited,
            _ => MarketError::Unavailable,
        });
    }
    if reply.msg_type.as_deref() != Some("trading_times") {
        return Err(MarketError::Unavailable);
    }
    let markets = reply.trading_times.ok_or(MarketError::Unavailable)?.markets;
    let mut hours = HashMap::new();
    for symbol in markets
        .into_iter()
        .flat_map(|market| market.submarkets)
        .flat_map(|submarket| submarket.symbols)
    {
        if let Some(open) = symbol
            .times
            .as_ref()
            .and_then(|times| open_spans(times, day_ms))
        {
            hours.insert(symbol.underlying_symbol, open);
        }
    }
    Ok(hours)
}

/// What one subscription frame carries.
#[derive(Debug)]
pub(crate) enum Push {
    /// Forming candles, possibly none for heartbeats and other messages.
    Candles(Vec<Candle>),
    /// The venue reports the market closed and sends no updates.
    MarketClosed,
}

/// Parses a subscription frame `raw` for `series` at receipt time `now_ms`.
/// The first `candles` reply and each `ohlc` push yield forming candles;
/// heartbeats and other messages yield none. `MarketIsClosed` returns
/// MarketClosed; other error objects map as in history.
pub(crate) fn parse_frame(raw: &str, series: &Series, now_ms: u64) -> Result<Push, MarketError> {
    let reply: Reply = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if let Some(error) = reply.error {
        if error.code == "MarketIsClosed" {
            return Ok(Push::MarketClosed);
        }
        return Err(venue_error(&error.code));
    }
    let candles = match reply.msg_type.as_deref() {
        Some("candles") => rows(
            reply.candles.unwrap_or_default(),
            series,
            WS,
            |_| false,
            now_ms,
        )?,
        Some("ohlc") => {
            let bar = reply.ohlc.ok_or(MarketError::Unavailable)?;
            if bar.symbol != symbol(&series.instrument)?
                || bar.granularity != series_granularity(series)?
            {
                return Ok(Push::Candles(Vec::new()));
            }
            vec![quote_candle(
                series,
                bar.open_time,
                [&bar.open, &bar.high, &bar.low, &bar.close],
                Receipt {
                    source: WS,
                    feed_state: FeedState::Live,
                    received_at_ms: now_ms,
                    event_ts_ms: Some(seconds_to_ms(bar.epoch)?),
                    is_final: false,
                },
            )?]
        }
        _ => Vec::new(),
    };
    Ok(Push::Candles(candles))
}

/// Infers closure for pushes without a closed-bar flag.
#[derive(Default)]
struct Closer {
    /// Latest bar forwarded, kept until a later bar starts.
    last: Option<Candle>,
}

impl Closer {
    /// Returns `incoming` candles with closure applied at receipt time
    /// `now_ms`. A bar whose end has passed is final, the previous bar is
    /// re-emitted as final when a later bar starts, and updates older than
    /// the latest bar are dropped.
    fn apply(&mut self, incoming: Vec<Candle>, now_ms: u64) -> Vec<Candle> {
        let mut out = Vec::new();
        for mut candle in incoming {
            if let Some(last) = self.last.take() {
                if candle.start_ms < last.start_ms {
                    self.last = Some(last);
                    continue;
                }
                if candle.start_ms > last.start_ms && !last.is_final {
                    out.push(Candle {
                        is_final: true,
                        ..last
                    });
                }
            }
            candle.is_final = candle.end_ms <= now_ms;
            self.last = Some(candle.clone());
            out.push(candle);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        extract::{
            State, WebSocketUpgrade,
            ws::{Message as ServerMessage, WebSocket},
        },
        response::Response,
        routing::get,
    };
    use std::sync::atomic::AtomicUsize;

    /// Builds the series `id` at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Accepts Deriv underlying symbols as spot IDs and rejects other forms.
    #[test]
    fn resolves_symbols_and_granularities() {
        for accepted in [
            "deriv:spot:frxEURGBP",
            "deriv:spot:R_100",
            "deriv:spot:1HZ100V",
        ] {
            let instrument: Instrument = accepted.parse().unwrap();
            assert_eq!(
                symbol(&instrument).unwrap(),
                instrument.venue_market_id(),
                "{accepted}"
            );
        }
        for rejected in [
            "deriv:perp:frxEURGBP",
            "deriv:future:R_100",
            "deriv:spot:EUR/GBP",
            "deriv:spot:frx-EURGBP",
            "deriv:spot:R",
            "bybit:spot:frxEURGBP",
        ] {
            let instrument: Instrument = rejected.parse().unwrap();
            assert!(
                matches!(symbol(&instrument), Err(MarketError::InvalidRequest(_))),
                "{rejected}"
            );
        }
        let long: Instrument = format!("deriv:spot:{}", "A".repeat(31)).parse().unwrap();
        assert!(symbol(&long).is_err());
        assert_eq!(granularity(Timeframe::EightHours), Some(28_800));
        assert!(granularity(Timeframe::Week).is_none());
        for timeframe in TIMEFRAMES {
            assert!(granularity(*timeframe).is_some());
        }
    }

    /// Publishes 10m natively like Python's deriv feed, so the served
    /// provenance is the venue's own and no 10m<-5m fold exists.
    #[test]
    fn publishes_native_ten_minutes() {
        assert_eq!(granularity(Timeframe::TenMinutes), Some(600));
        assert!(TIMEFRAMES.contains(&Timeframe::TenMinutes));
        let derived = joseph_market_core::aggregate::derived_timeframes(TIMEFRAMES);
        assert!(
            !derived
                .iter()
                .any(|(target, _)| *target == Timeframe::TenMinutes),
            "10m must not fold from 5m: {derived:?}"
        );
        assert!(derived.contains(&(Timeframe::FortyFiveMinutes, Timeframe::FifteenMinutes)));
    }

    /// Reports zero volume as missing rather than measured.
    #[test]
    fn discloses_missing_volume() {
        /// Clock fixed at the Unix epoch.
        struct Fixed;
        impl Clock for Fixed {
            /// Returns the epoch.
            fn now_ms(&self) -> u64 {
                0
            }
        }
        let deriv = Deriv::new(DerivEndpoints::default(), Arc::new(Fixed)).unwrap();
        let instrument: Instrument = "deriv:spot:frxEURGBP".parse().unwrap();
        assert_eq!(deriv.volume(&instrument).unwrap(), Volume::Missing);
        assert_eq!(
            deriv.capabilities(&instrument).unwrap().live,
            LiveMode::NativeWebSocket
        );
        let other: Instrument = "deriv:perp:frxEURGBP".parse().unwrap();
        assert!(deriv.volume(&other).is_err());
    }

    /// Parses documented number prices exactly with zero volume and closure by time.
    #[test]
    fn parses_history_fixture() {
        let raw = include_str!("../fixtures/deriv/candles_1m.json");
        let series = series("deriv:spot:frxEURGBP", Timeframe::Minute);
        let candles = parse_history(raw, &series, 1_700_000_150_000).unwrap();
        assert_eq!(candles.len(), 3);
        assert_eq!(candles[0].start_ms, 1_699_999_980_000);
        assert_eq!(candles[0].open.to_string(), "0.8653");
        assert_eq!(candles[0].close.to_string(), "0.86537");
        assert_eq!(candles[2].high.to_string(), "0.86561");
        assert!(candles.iter().all(|bar| bar.base_volume.is_zero()
            && bar.quote_turnover.is_none()
            && bar.trade_count.is_none()));
        assert!(candles[1].is_final);
        assert!(!candles[2].is_final);
        assert_eq!(candles[2].source.to_string(), "deriv.rest");
        assert_eq!(candles[2].instrument_id.to_string(), "deriv:spot:frxEURGBP");
    }

    /// Maps throttles, rejected symbols, closed markets and malformed data.
    #[test]
    fn maps_history_failures() {
        let series = series("deriv:spot:frxEURGBP", Timeframe::Minute);
        let throttled = include_str!("../fixtures/deriv/rate_limited.json");
        assert!(matches!(
            parse_history(throttled, &series, 0),
            Err(MarketError::RateLimited)
        ));
        let invalid = include_str!("../fixtures/deriv/invalid_symbol.json");
        assert!(matches!(
            parse_history(invalid, &series, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        let closed =
            r#"{"error":{"code":"MarketIsClosed","message":"closed"},"msg_type":"ticks_history"}"#;
        assert!(parse_history(closed, &series, 0).unwrap().is_empty());
        let empty = r#"{"candles":[],"msg_type":"candles","echo_req":{}}"#;
        assert!(parse_history(empty, &series, 0).unwrap().is_empty());
        for malformed in [
            r#"{"error":{"code":"InternalError","message":"x"},"msg_type":"ticks_history"}"#,
            r#"{"candles":[{"epoch":1700000010,"open":1,"high":1,"low":1,"close":1}],"msg_type":"candles"}"#,
            r#"{"candles":[{"epoch":1700000040,"open":"x","high":1,"low":1,"close":1}],"msg_type":"candles"}"#,
            r#"{"candles":[{"epoch":1700000040,"open":1,"high":1,"low":1}],"msg_type":"candles"}"#,
            r#"{"history":{"prices":[1],"times":[1700000040]},"msg_type":"history"}"#,
            r#"{"candles":[{"epoch":1700000040,"open":1,"high":1,"low":1,"close":1},{"epoch":1700000040,"open":1,"high":1,"low":1,"close":1}],"msg_type":"candles"}"#,
            "<html>",
        ] {
            assert!(
                matches!(
                    parse_history(malformed, &series, 0),
                    Err(MarketError::Unavailable)
                ),
                "{malformed}"
            );
        }
        assert!(matches!(
            parse_frame(throttled, &series, 0),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_frame(closed, &series, 0),
            Ok(Push::MarketClosed)
        ));
    }

    /// Returns the candles of a parsed `push`, failing on a closed market.
    fn pushed(push: Push) -> Vec<Candle> {
        match push {
            Push::Candles(candles) => candles,
            Push::MarketClosed => panic!("unexpected MarketIsClosed"),
        }
    }

    /// Reads every symbol's hours from the fixture: a closed day, sessions
    /// ending early or at the end of the day, and unreadable times skipped.
    #[test]
    fn parses_trading_times_fixture() {
        // 2026-12-04, a Friday, 00:00 UTC.
        let day = 1_796_342_400_000;
        let hours =
            parse_trading_times(include_str!("../fixtures/deriv/trading_times.json"), day).unwrap();
        let hour = 3_600_000;
        assert_eq!(hours["frxEURGBP"], [(day, day + 21 * hour)]);
        assert_eq!(hours["R_100"], [(day, day + 24 * hour)]);
        assert_eq!(
            hours["OTC_DJI"],
            [
                (day + 30 * 60_000, day + 12 * hour),
                (day + 13 * hour, day + 20 * hour)
            ]
        );
        assert!(hours["frxXAUUSD"].is_empty());
        assert!(!hours.contains_key("frxBROKEN"));
        assert!(!hours.contains_key("frxUNPAIRED"));
        for (raw, expected) in [
            ("00:00:00", Some(0)),
            ("23:59:59", Some(86_400)),
            ("20:55:00", Some(75_300)),
            ("24:00:00", None),
            ("9:00:00", None),
            ("09:00", None),
            ("--", None),
        ] {
            assert_eq!(day_seconds(raw), expected, "{raw}");
        }
        let throttled = include_str!("../fixtures/deriv/rate_limited.json");
        assert!(matches!(
            parse_trading_times(throttled, day),
            Err(MarketError::RateLimited)
        ));
        let invalid = include_str!("../fixtures/deriv/invalid_symbol.json");
        assert!(matches!(
            parse_trading_times(invalid, day),
            Err(MarketError::Unavailable)
        ));
        assert!(parse_trading_times(r#"{"msg_type":"candles"}"#, day).is_err());
        assert_eq!(utc_date(day / DAY_MS).unwrap(), "2026-12-04");
    }

    /// Parses the subscription snapshot and pushes and closes each bar when the next begins.
    #[test]
    fn parses_stream_fixture_and_infers_closure() {
        let fixture: Vec<String> =
            serde_json::from_str(include_str!("../fixtures/deriv/ws_ohlc_1m.json")).unwrap();
        let series = series("deriv:spot:frxEURGBP", Timeframe::Minute);
        let mut closer = Closer::default();
        let mut run =
            |raw: &str, now| closer.apply(pushed(parse_frame(raw, &series, now).unwrap()), now);
        let snapshot = run(&fixture[0], 1_700_000_045_000);
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].start_ms, 1_700_000_040_000);
        assert!(!snapshot[0].is_final);
        assert_eq!(snapshot[0].source.to_string(), "deriv.ws");
        let update = run(&fixture[1], 1_700_000_052_000);
        assert_eq!(update.len(), 1);
        assert_eq!(update[0].close.to_string(), "0.8654");
        assert_eq!(update[0].event_ts_ms, Some(1_700_000_052_000));
        assert!(update[0].base_volume.is_zero());
        let rollover = run(&fixture[2], 1_700_000_101_000);
        assert_eq!(rollover.len(), 2);
        assert_eq!(rollover[0].start_ms, 1_700_000_040_000);
        assert!(rollover[0].is_final);
        assert_eq!(rollover[0].close.to_string(), "0.8654");
        assert_eq!(rollover[1].start_ms, 1_700_000_100_000);
        assert!(!rollover[1].is_final);
        assert!(run(&fixture[3], 1_700_000_102_000).is_empty());
        assert!(run(&fixture[4], 1_700_000_102_000).is_empty());
        let mut stale = Closer {
            last: rollover.last().cloned(),
        };
        assert!(
            stale
                .apply(pushed(parse_frame(&fixture[1], &series, 0).unwrap()), 0)
                .is_empty()
        );
        assert!(parse_frame("[]", &series, 0).is_err());
    }

    /// Mock endpoint state counting connections and requests.
    #[derive(Default)]
    struct Mock {
        /// WebSocket connections accepted.
        connections: AtomicUsize,
        /// History requests answered.
        requests: AtomicUsize,
    }

    /// Upgrades a mock public connection.
    async fn upgrade(State(mock): State<Arc<Mock>>, upgrade: WebSocketUpgrade) -> Response {
        mock.connections.fetch_add(1, Ordering::SeqCst);
        upgrade.on_upgrade(move |socket| session(socket, mock))
    }

    /// Answers each request with an empty candles reply echoing its `req_id`,
    /// after an unrelated message, and closes after the third request.
    async fn session(mut socket: WebSocket, mock: Arc<Mock>) {
        while let Some(Ok(ServerMessage::Text(raw))) = socket.recv().await {
            let request: Value = serde_json::from_str(raw.as_str()).unwrap();
            assert_eq!(request["style"], "candles");
            let served = mock.requests.fetch_add(1, Ordering::SeqCst) + 1;
            let noise = json!({"msg_type": "ping", "ping": "pong", "req_id": 0});
            let reply = json!({"msg_type": "candles", "candles": [], "req_id": request["req_id"], "echo_req": request});
            for frame in [noise, reply] {
                socket
                    .send(ServerMessage::Text(frame.to_string().into()))
                    .await
                    .unwrap();
            }
            if served == 3 {
                break;
            }
        }
    }

    /// Reuses one connection for sequential requests and replaces it once closed.
    #[tokio::test]
    async fn pool_reuses_connections_and_replaces_closed_ones() {
        let mock = Arc::new(Mock::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/ws", get(upgrade))
            .with_state(mock.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let pool = Pool::new(format!("ws://{addr}/ws"));
        for _ in 0..5 {
            let reply = pool
                .request(json!({"ticks_history": "R_100", "style": "candles", "end": "latest"}))
                .await
                .unwrap();
            assert!(reply_id(&reply).is_some());
        }
        assert_eq!(mock.requests.load(Ordering::SeqCst), 5);
        assert_eq!(mock.connections.load(Ordering::SeqCst), 2);
        server.abort();
        let closed = Pool::new(format!("ws://{addr}/ws"));
        assert!(matches!(
            closed.request(json!({"style": "candles"})).await,
            Err(MarketError::Unavailable)
        ));
    }
}
