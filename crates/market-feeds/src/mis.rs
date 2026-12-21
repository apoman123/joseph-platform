// SPDX-License-Identifier: MIT
//! MIS snapshot feed: quote parsing, cache keys and the client.
//!
//! Ported rule for rule from the Python service's
//! `joseph.market_data.adapters.twse.mis_feed`. The Market Information
//! System serves TWSE (`tse_`) and TPEx (`otc_`) listings from one host
//! behind one pace: Python shares a single token bucket
//! (`RateLimiter(0.5, 1)`) between the two venue clients, mirrored here by
//! [`MisPacer`]. One [`MisClient`] serves one market.
//!
//! Callers arriving within [`MIS_COALESCE`] of each other share one round
//! of requests ([`MIS_BATCH`] symbols each), and a symbol fetched within
//! [`MIS_CACHE_MS`] is served from memory, so the recorder stays within
//! TWSE's limits. A symbol MIS does not publish answers an empty record and
//! is cached as unknown for the reuse window, as Python does.

use crate::{http, mis_bars::MisSnapshot, twse};
use jiff::{
    civil::{Date, Time},
    tz::{Offset, TimeZone},
};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

/// MIS origin serving both exchanges' snapshot channels.
pub const MIS_URL: &str = "https://mis.twse.com.tw";
/// MIS channel prefix of TWSE listings (``tse_2330.tw``).
pub const MIS_MARKET: &str = "tse";
/// MIS channel prefix of TPEx listings (``otc_6488.tw``).
pub const MIS_MARKET_OTC: &str = "otc";
/// Per-symbol reuse window (MIS data times advanced every 4 s at most).
pub const MIS_CACHE_MS: u64 = 4_000;
/// Symbols per request.
pub const MIS_BATCH: usize = 40;
/// Window in which concurrent callers join one round of requests.
pub const MIS_COALESCE: Duration = Duration::from_millis(20);
/// Sustained pace of the shared MIS host: one request per two seconds, as
/// Python's `RateLimiter(0.5, 1)` token bucket does.
pub const MIS_PACE: Duration = Duration::from_secs(2);

/// Locks `mutex`, recovering the data of a panicked holder.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Returns the shares of one board lot, as Python's
/// `instruments.BOARD_LOT` does.
pub fn board_lot() -> Decimal {
    Decimal::from(1000)
}

/// Returns the MIS channel of a security: `{market}_{code}.tw`.
///
/// # Args
///
/// - `code`: security code.
/// - `market`: MIS market prefix (``tse`` for TWSE, ``otc`` for TPEx).
pub fn mis_key(code: &str, market: &str) -> String {
    format!("{market}_{code}.tw")
}

/// Coerces a record value to stripped text. MIS publishes strings; a JSON
/// number stringifies like Python's `str(value)` does, and anything else is
/// missing.
fn mis_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.trim().to_owned(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

/// Parses a record number with the report parser's sentinels and comma
/// groups, as Python's `dates.number` does.
fn mis_number(value: Option<&Value>) -> Option<Decimal> {
    match value {
        Some(Value::String(text)) => twse::number(text),
        Some(Value::Number(number)) => twse::number(&number.to_string()),
        _ => None,
    }
}

/// Parses ``a``/``f`` (or ``b``/``g``) underscore lists into levels.
///
/// Market-order queues (price 0) and missing values are skipped; sizes are
/// converted from board lots to shares. The shorter list ends the pairing,
/// as Python's ``zip(..., strict=False)`` does. Mirrors `_levels`.
fn levels(prices: Option<&Value>, sizes: Option<&Value>) -> Vec<(Decimal, Decimal)> {
    let mut out = Vec::new();
    let price_text = mis_text(prices);
    let size_text = mis_text(sizes);
    let price_texts: Vec<&str> = price_text.split('_').collect();
    let size_texts: Vec<&str> = size_text.split('_').collect();
    for (price_text, size_text) in price_texts.iter().zip(size_texts.iter()) {
        let (Some(price), Some(size)) = (twse::number(price_text), twse::number(size_text)) else {
            continue;
        };
        if price <= Decimal::ZERO {
            continue;
        }
        out.push((price, size * board_lot()));
    }
    out
}

/// Converts an `HH:MM:SS` Taipei time on `day` to epoch milliseconds.
///
/// Python's `datetime.time.fromisoformat` accepts the extended forms; the
/// fractional part truncates to milliseconds and a malformed time is None.
/// Mirrors `_clock_ms`.
fn clock_ms(day: Date, text: &str) -> Option<u64> {
    let parts: Vec<&str> = text.split(':').collect();
    if !matches!(parts.len(), 2 | 3) {
        return None;
    }
    let mut fields = [0i8; 3];
    for (index, part) in parts.iter().enumerate() {
        let whole = part.split_once('.').map_or(*part, |(head, _)| head);
        if whole.is_empty() || !whole.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        fields[index] = whole.parse().ok()?;
    }
    let moment = Time::new(fields[0], fields[1], fields[2], 0).ok()?;
    let zoned = day
        .to_datetime(moment)
        .to_zoned(TimeZone::fixed(Offset::constant(8)))
        .ok()?;
    u64::try_from(zoned.timestamp().as_millisecond()).ok()
}

/// Parsed MIS record of one security.
///
/// Mirrors Python's `mis_feed.MisQuote`.
#[derive(Clone, Debug)]
pub struct MisQuote {
    /// Security code.
    pub code: String,
    /// Snapshot for bar building.
    pub snapshot: MisSnapshot,
    /// Reference price ``y``.
    pub previous_close: Option<Decimal>,
    /// Bid ``(price, shares)`` levels, best first.
    pub bids: Vec<(Decimal, Decimal)>,
    /// Ask ``(price, shares)`` levels, best first.
    pub asks: Vec<(Decimal, Decimal)>,
    /// Receipt time (epoch ms).
    pub received_ms: u64,
}

impl MisQuote {
    /// Returns the newest known trade price (``z``, else ``trade.z``).
    pub fn last(&self) -> Option<Decimal> {
        self.snapshot.last_price.or(self.snapshot.trade_price)
    }
}

/// Parses one ``msgArray`` record of ``getStockInfo.jsp``.
///
/// Unknown symbols come back as ``{"c": "", ...}`` and malformed records (a
/// missing code, a non-digit ``tlong`` or an invalid eight-digit ``d`` date)
/// parse to None, as Python's `parse_mis_record` does.
///
/// # Args
///
/// - `record`: one JSON record.
/// - `received_ms`: receipt time, epoch milliseconds.
///
/// # Returns
///
/// The quote, or None for an empty or malformed record.
pub fn parse_mis_record(record: &Value, received_ms: u64) -> Option<MisQuote> {
    let code = mis_text(record.get("c"));
    let tlong = mis_text(record.get("tlong"));
    let day_text = mis_text(record.get("d"));
    if code.is_empty()
        || tlong.is_empty()
        || !tlong.bytes().all(|byte| byte.is_ascii_digit())
        || day_text.len() != 8
        || !day_text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let data_ms = tlong.parse().ok()?;
    let day = Date::new(
        day_text[..4].parse().ok()?,
        day_text[4..6].parse().ok()?,
        day_text[6..].parse().ok()?,
    )
    .ok()?;
    let trade = record.get("trade").filter(|trade| trade.is_object());
    let (trade_price, trade_ms) = match trade {
        Some(trade) => (
            mis_number(trade.get("z")),
            clock_ms(day, &mis_text(trade.get("t"))),
        ),
        None => (None, None),
    };
    let lots = mis_number(record.get("v")).unwrap_or(Decimal::ZERO);
    let bids = levels(record.get("b"), record.get("g"));
    let asks = levels(record.get("a"), record.get("f"));
    let snapshot = MisSnapshot {
        day,
        data_ms,
        cumulative_volume: lots * board_lot(),
        last_price: mis_number(record.get("z")),
        trade_price,
        trade_ms,
        day_open: mis_number(record.get("o")),
        day_high: mis_number(record.get("h")),
        day_low: mis_number(record.get("l")),
        best_bid: bids.first().map(|(price, _)| *price),
        best_ask: asks.first().map(|(price, _)| *price),
    };
    Some(MisQuote {
        code,
        snapshot,
        previous_close: mis_number(record.get("y")),
        bids,
        asks,
        received_ms,
    })
}

/// Shared minimum-interval pacer of the MIS host.
///
/// Python serves both venues from one host behind one token bucket
/// (`RateLimiter(0.5, 1)`): one request per two seconds, sustained. The
/// pacer mirrors that pace for the two venue clients; tests inject a zero
/// gap. Callers serialize on the pacer, which is the point: MIS is one
/// host.
pub struct MisPacer {
    /// Smallest interval between two request starts.
    min_gap: Duration,
    /// Start of the newest request, None before the first.
    last: tokio::sync::Mutex<Option<Instant>>,
}

impl MisPacer {
    /// Builds a pacer allowing one request per `min_gap`.
    pub fn new(min_gap: Duration) -> Self {
        Self {
            min_gap,
            last: tokio::sync::Mutex::new(None),
        }
    }

    /// Waits until the next request may start, then stamps it.
    pub async fn acquire(&self) {
        let mut last = self.last.lock().await;
        if let Some(at) = *last {
            let elapsed = at.elapsed();
            if elapsed < self.min_gap {
                tokio::time::sleep(self.min_gap - elapsed).await;
            }
        }
        *last = Some(Instant::now());
    }
}

/// State of one client behind its lock; no await happens under it.
#[derive(Default)]
struct MisState {
    /// Parsed quote per requested code, None while unknown.
    cache: HashMap<String, Option<MisQuote>>,
    /// Receipt time of the newest fetch per code.
    cached_at: HashMap<String, u64>,
    /// Codes awaiting the next round, ascending.
    pending: BTreeSet<String>,
    /// Callers waiting on the round that takes `pending`.
    waiters: Vec<oneshot::Sender<Result<(), MarketError>>>,
    /// The flusher task, None when the client is idle.
    flusher: Option<tokio::task::JoinHandle<()>>,
}

/// Everything the flusher task needs, shared with the client.
struct MisInner {
    /// HTTP client of the host.
    http: reqwest::Client,
    /// Origin of the MIS host.
    origin: String,
    /// Time source stamping requests and cache windows.
    clock: Arc<dyn Clock>,
    /// MIS market prefix of the channels (``tse``/``otc``).
    market: String,
    /// Shared pace of the MIS host.
    pacer: Arc<MisPacer>,
    /// Symbols per request.
    batch: usize,
    /// Reuse window per symbol, in milliseconds.
    cache_ms: u64,
    /// Window in which concurrent callers join one round.
    coalesce: Duration,
    /// Requests sent so far.
    requests: AtomicU64,
    /// Cache, pending codes and waiters.
    state: Mutex<MisState>,
}

/// Batched, cached and coalesced MIS snapshot requests.
///
/// Mirrors Python's `mis_feed.MisClient`: callers arriving within
/// [`MIS_COALESCE`] of each other share one round of requests (`batch`
/// symbols each), and a symbol fetched within `cache_ms` is served from
/// memory. MIS serves TWSE (`tse_`) and TPEx (`otc_`) listings from the
/// same host; one client serves one market.
pub struct MisClient {
    /// Shared state with the flusher task.
    inner: Arc<MisInner>,
}

impl MisClient {
    /// Builds a client of `origin` serving `market`'s channels, paced by
    /// the shared `pacer` and timestamped by `clock`.
    ///
    /// # Args
    ///
    /// - `origin`: HTTP origin of the MIS host ([`MIS_URL`] in production).
    /// - `clock`: time source.
    /// - `market`: MIS market prefix of the channels (``tse``/``otc``).
    /// - `pacer`: shared pace of the MIS host.
    /// - `batch`: symbols per request.
    /// - `cache_ms`: reuse window per symbol, in milliseconds.
    /// - `coalesce`: window in which concurrent callers join one round.
    pub fn new(
        origin: &str,
        clock: Arc<dyn Clock>,
        market: &str,
        pacer: Arc<MisPacer>,
        batch: usize,
        cache_ms: u64,
        coalesce: Duration,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            inner: Arc::new(MisInner {
                http: http::client()?,
                origin: origin.to_owned(),
                clock,
                market: market.to_owned(),
                pacer,
                batch,
                cache_ms,
                coalesce,
                requests: AtomicU64::new(0),
                state: Mutex::default(),
            }),
        })
    }

    /// Returns the MIS requests sent so far.
    pub fn requests(&self) -> u64 {
        self.inner.requests.load(Ordering::Relaxed)
    }

    /// Returns the latest MIS quote of each code.
    ///
    /// Codes MIS does not publish (unknown symbols answer an empty record)
    /// are absent. When the round that fetched the codes failed, every
    /// caller of that round sees the error, as Python propagates it to all
    /// coalesced waiters.
    ///
    /// # Args
    ///
    /// - `codes`: security codes.
    ///
    /// # Returns
    ///
    /// The quotes of the codes MIS knows, by code.
    pub async fn quotes(&self, codes: &[String]) -> Result<HashMap<String, MisQuote>, MarketError> {
        let now = self.inner.clock.now_ms();
        let missing: Vec<String> = {
            let state = lock(&self.inner.state);
            codes
                .iter()
                .filter(|code| {
                    state
                        .cached_at
                        .get(*code)
                        .is_none_or(|&at| now.saturating_sub(at) >= self.inner.cache_ms)
                })
                .cloned()
                .collect()
        };
        if !missing.is_empty() {
            let (sender, receiver) = oneshot::channel();
            {
                let mut state = lock(&self.inner.state);
                // The set dedupes, as Python's `dict.fromkeys` feed does.
                state.pending.extend(missing);
                state.waiters.push(sender);
                // The idle mark happens under the same lock as the pending
                // add: a flusher exiting finds no work and clears its mark,
                // a caller after it spawns the next flusher, and one before
                // finds work here. No wakeup is lost.
                let spawn = state
                    .flusher
                    .as_ref()
                    .is_none_or(|handle| handle.is_finished());
                if spawn {
                    let inner = self.inner.clone();
                    state.flusher = Some(tokio::spawn(async move { flush(inner).await }));
                }
            }
            match receiver.await {
                Ok(result) => result?,
                // The flusher died without resolving this caller (a panic);
                // treat it as an unavailable venue.
                Err(_) => return Err(MarketError::Unavailable),
            }
        }
        let state = lock(&self.inner.state);
        Ok(codes
            .iter()
            .filter_map(|code| {
                state
                    .cache
                    .get(code)
                    .and_then(|quote| quote.as_ref())
                    .map(|quote| (code.clone(), quote.clone()))
            })
            .collect())
    }
}

/// Sends pending symbols in batches until none are left.
///
/// Callers that arrive while a batch is in flight are served by the next
/// round, as Python's `_flush` does.
async fn flush(inner: Arc<MisInner>) {
    loop {
        {
            let mut state = lock(&inner.state);
            if state.pending.is_empty() {
                state.flusher = None;
                return;
            }
        }
        // The coalesce window lets concurrent callers join this round.
        tokio::time::sleep(inner.coalesce).await;
        let (codes, waiters) = {
            let mut state = lock(&inner.state);
            let codes: Vec<String> = state.pending.iter().cloned().collect();
            state.pending.clear();
            (codes, std::mem::take(&mut state.waiters))
        };
        let mut failure = None;
        for chunk in codes.chunks(inner.batch) {
            if let Err(err) = fetch(&inner, chunk).await {
                failure = Some(err);
                break;
            }
        }
        for waiter in waiters {
            // A dropped sender is a caller that went away; nothing to serve.
            let _ = waiter.send(match &failure {
                Some(err) => Err(err.clone()),
                None => Ok(()),
            });
        }
    }
}

/// Requests one batch of codes.
///
/// Every requested code is cached as unknown first (MIS answers unknown
/// symbols an empty record), then each parsed record replaces it, as
/// Python's `_fetch` does. A non-2xx status, a malformed body or an
/// ``rtcode`` other than ``0000`` is Unavailable.
async fn fetch(inner: &Arc<MisInner>, codes: &[String]) -> Result<(), MarketError> {
    inner.pacer.acquire().await;
    inner.requests.fetch_add(1, Ordering::Relaxed);
    let ex_ch: String = codes
        .iter()
        .map(|code| mis_key(code, &inner.market))
        .collect::<Vec<_>>()
        .join("|");
    let stamp = inner.clock.now_ms().to_string();
    let url = format!("{}/stock/api/getStockInfo.jsp", inner.origin);
    let reply = http::send(
        inner.http.get(&url).query(&[
            ("ex_ch", ex_ch.as_str()),
            ("json", "1"),
            ("delay", "0"),
            ("_", stamp.as_str()),
        ]),
        http::MAX_RESPONSE_BYTES,
    )
    .await?;
    if !(200..300).contains(&reply.status) {
        return Err(MarketError::Unavailable);
    }
    let payload: Value =
        serde_json::from_slice(&reply.body).map_err(|_| MarketError::Unavailable)?;
    if payload.get("rtcode").and_then(Value::as_str) != Some("0000") {
        return Err(MarketError::Unavailable);
    }
    let now = inner.clock.now_ms();
    {
        let mut state = lock(&inner.state);
        for code in codes {
            state.cache.insert(code.clone(), None);
            state.cached_at.insert(code.clone(), now);
        }
    }
    if let Some(records) = payload.get("msgArray").and_then(Value::as_array) {
        for record in records {
            if let Some(quote) = parse_mis_record(record, now) {
                let code = quote.code.clone();
                let mut state = lock(&inner.state);
                state.cache.insert(code.clone(), Some(quote));
                state.cached_at.insert(code, now);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::Query,
        http::Uri,
        response::{IntoResponse, Response},
    };
    use joseph_market_core::calendar::XTAI;
    use serde_json::json;

    /// 2026-11-23 09:00 Taipei, the day the MIS fixtures stamp.
    fn open() -> u64 {
        XTAI.session(Date::new(2026, 11, 23).unwrap())
            .unwrap()
            .open_ms
    }

    /// Manually advanced test clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the manually set time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Answers a request path and query with JSON, or None for HTTP 404.
    type Responder = Arc<dyn Fn(&str, &HashMap<String, String>) -> Option<Value> + Send + Sync>;

    /// Local stand-in for the MIS host.
    struct Mock {
        /// HTTP origin of the server.
        origin: String,
    }

    /// Starts a mock MIS answering with `responder`.
    async fn serve(responder: Responder) -> Mock {
        let app = Router::new().fallback(
            move |uri: Uri, Query(query): Query<HashMap<String, String>>| {
                let responder = responder.clone();
                async move {
                    let answer: Response = match responder(uri.path(), &query) {
                        Some(body) => Json(body).into_response(),
                        None => axum::http::StatusCode::NOT_FOUND.into_response(),
                    };
                    answer
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Mock { origin }
    }

    /// Builds a minimal MIS body: one record per code, last price 100.
    fn mis_body(codes: &[&str], tlong: u64, lots: u64) -> Value {
        json!({
            "rtcode": "0000",
            "msgArray": codes.iter().map(|code| json!({
                "c": code,
                "tlong": tlong.to_string(),
                "d": "20261123",
                "z": "100.0000",
                "v": lots.to_string(),
                "a": "100.5000_",
                "f": "1_",
                "b": "100.0000_",
                "g": "2_",
            })).collect::<Vec<_>>(),
        })
    }

    /// Returns the codes of an ``ex_ch`` list, stripping the channel ends.
    fn requested_codes(query: &HashMap<String, String>) -> Vec<String> {
        query
            .get("ex_ch")
            .map(|channels| {
                channels
                    .split('|')
                    .map(|channel| channel[4..channel.len() - 3].to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// A zero-gap pacer keeps tests fast; production paces at [`MIS_PACE`].
    fn test_pacer() -> Arc<MisPacer> {
        Arc::new(MisPacer::new(Duration::ZERO))
    }

    /// Empty or malformed records fail; market-order levels are dropped.
    #[test]
    fn parses_records_or_rejects_them() {
        assert!(parse_mis_record(&json!({"c": "", "tv": "-"}), 0).is_none());
        assert!(parse_mis_record(&json!({"c": "1", "tlong": "x", "d": "20261123"}), 0).is_none());
        assert!(parse_mis_record(&json!({"c": "1", "tlong": "1", "d": "20261399"}), 0).is_none());
        let quote = parse_mis_record(
            &json!({
                "c": "2454",
                "tlong": (open() + 60_000).to_string(),
                "d": "20261123",
                "z": "-",
                "v": "-",
                "a": "-",
                "f": "-",
                "b": "0.0000_3685.0000_",
                "g": "12_34_",
                "trade": {"t": "bad", "z": "3685.0000"},
            }),
            5,
        )
        .unwrap();
        assert!(quote.asks.is_empty());
        assert_eq!(quote.bids, vec![(dec("3685"), dec("34000"))]);
        assert_eq!(quote.snapshot.cumulative_volume, Decimal::ZERO);
        assert_eq!(quote.snapshot.trade_ms, None);
        assert_eq!(quote.last(), Some(dec("3685")));
        // The data time is the Taipei wall clock on the record's day.
        assert_eq!(quote.snapshot.data_ms, open() + 60_000);
    }

    /// Parses a decimal string.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Channels name their market and exchange suffix.
    #[test]
    fn keys_name_the_channels() {
        assert_eq!(mis_key("2330", MIS_MARKET), "tse_2330.tw");
        assert_eq!(mis_key("6488", MIS_MARKET_OTC), "otc_6488.tw");
    }

    /// Concurrent callers share one request; fresh codes come from memory.
    #[tokio::test]
    async fn client_caches_and_coalesces() {
        let open = open();
        let clock = Arc::new(ManualClock(AtomicU64::new(open)));
        let mock = serve(Arc::new(move |_path, query| {
            let requested = requested_codes(query);
            let codes: Vec<&str> = requested
                .iter()
                .map(String::as_str)
                .filter(|code| *code != "0000")
                .collect();
            Some(mis_body(&codes, open, 1))
        }))
        .await;
        let client = MisClient::new(
            &mock.origin,
            clock.clone(),
            MIS_MARKET,
            test_pacer(),
            2,
            MIS_CACHE_MS,
            MIS_COALESCE,
        )
        .unwrap();
        let first_codes = ["2330".to_owned(), "0050".to_owned()];
        let second_codes = ["2317".to_owned(), "0000".to_owned()];
        let (first, second) =
            tokio::join!(client.quotes(&first_codes), client.quotes(&second_codes),);
        let first = first.unwrap();
        let second = second.unwrap();
        assert_eq!(first.len(), 2);
        assert_eq!(second.len(), 1); // 0000 answers no record.
        assert_eq!(client.requests(), 2); // Three codes in batches of two.
        let fresh = ["2330".to_owned()];
        assert_eq!(client.quotes(&fresh).await.unwrap().len(), 1);
        assert_eq!(client.requests(), 2); // Still fresh.
        clock.0.fetch_add(5_000, Ordering::SeqCst);
        client.quotes(&fresh).await.unwrap();
        assert_eq!(client.requests(), 3); // The cache window elapsed.
    }

    /// Gate state of the mid-request test: both oneshots are consumed by
    /// the first request only.
    struct Gate {
        /// Release signal of the first request.
        release: Option<oneshot::Receiver<()>>,
        /// Started signal of the first request.
        started: Option<oneshot::Sender<()>>,
    }

    /// A caller joining while a batch is in flight gets the next batch.
    #[tokio::test]
    async fn client_serves_callers_arriving_mid_request() {
        let open = open();
        let clock = Arc::new(ManualClock(AtomicU64::new(open)));
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let (started_tx, started_rx) = oneshot::channel::<()>();
        let gate = Arc::new(Mutex::new(Gate {
            release: Some(release_rx),
            started: Some(started_tx),
        }));
        let handler_seen = seen.clone();
        let handler_gate = gate.clone();
        let app = Router::new().fallback(move |Query(query): Query<HashMap<String, String>>| {
            let seen = handler_seen.clone();
            let gate = handler_gate.clone();
            async move {
                let first = {
                    let mut seen = lock(&seen);
                    seen.push(query.get("ex_ch").cloned().unwrap_or_default());
                    seen.len() == 1
                };
                if first {
                    // Signal the test that the request is in flight,
                    // then wait for its release; the lock is never
                    // held across the await.
                    let (release_rx, started_tx) = {
                        let mut gate = lock(&gate);
                        (gate.release.take(), gate.started.take())
                    };
                    if let Some(started_tx) = started_tx {
                        let _ = started_tx.send(());
                    }
                    if let Some(release_rx) = release_rx {
                        let _ = release_rx.await;
                    }
                }
                let requested = requested_codes(&query);
                let codes: Vec<&str> = requested.iter().map(String::as_str).collect();
                Json(mis_body(&codes, open, 1)).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Arc::new(
            MisClient::new(
                &origin,
                clock,
                MIS_MARKET,
                test_pacer(),
                MIS_BATCH,
                MIS_CACHE_MS,
                MIS_COALESCE,
            )
            .unwrap(),
        );
        let first = tokio::spawn({
            let client = client.clone();
            async move { client.quotes(&["2330".to_owned()]).await }
        });
        started_rx.await.unwrap(); // The first request is in flight.
        let second = tokio::spawn({
            let client = client.clone();
            async move { client.quotes(&["0050".to_owned()]).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await; // As Python waits.
        release_tx.send(()).unwrap();
        assert_eq!(first.await.unwrap().unwrap().len(), 1);
        assert_eq!(second.await.unwrap().unwrap().len(), 1);
        assert_eq!(
            *lock(&seen),
            vec!["tse_2330.tw".to_owned(), "tse_0050.tw".to_owned()]
        );
    }

    /// A MIS error reaches all coalesced callers.
    #[tokio::test]
    async fn client_reports_errors_to_every_caller() {
        let clock = Arc::new(ManualClock(AtomicU64::new(0)));
        let mock = serve(Arc::new(|_path, _query| Some(json!({"rtcode": "9999"})))).await;
        let client = MisClient::new(
            &mock.origin,
            clock,
            MIS_MARKET,
            test_pacer(),
            MIS_BATCH,
            MIS_CACHE_MS,
            MIS_COALESCE,
        )
        .unwrap();
        let first_codes = ["2330".to_owned()];
        let second_codes = ["0050".to_owned()];
        let (first, second) =
            tokio::join!(client.quotes(&first_codes), client.quotes(&second_codes),);
        assert!(matches!(first, Err(MarketError::Unavailable)));
        assert!(matches!(second, Err(MarketError::Unavailable)));
    }
}
