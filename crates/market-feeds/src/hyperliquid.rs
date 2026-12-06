// SPDX-License-Identifier: MIT
//! Hyperliquid perpetual candles, predicted funding and L2 order books.
//!
//! Joseph IDs follow the Market service: `hyperliquid:perp:{coin}` with the
//! main perp dex coin name, such as `BTC` or `kPEPE`, and
//! `hyperliquid:perp:{dex}/{COIN}` for a builder-deployed (HIP-3) dex coin,
//! whose native name is `{dex}:{COIN}` (`xyz/TSLA` trades as `xyz:TSLA`).
//! Main-dex coins never contain `/`. Every venue request and subscription
//! uses the native name, and HIP-3 funding is read from the dex's own
//! `metaAndAssetCtxs`.
//!
//! History uses `POST /info` `candleSnapshot` (inclusive `endTime`, at most
//! 5,000 bars). Live bars use the `candle` subscription, which never flags a
//! closed bar, so each bar is confirmed over REST when the next one starts.
//! The venue's `1w` starts on Thursday and its `1M` is a 30-day epoch bucket,
//! so neither is offered. Funding is the hourly predicted rate from
//! `metaAndAssetCtxs`. The `l2Book` subscription pushes the top 20 levels per
//! side whole, so every message is a snapshot without a sequence number.
//! [Info endpoint](https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/info-endpoint)
//! · [WebSocket subscriptions](https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/websocket/subscriptions)

use crate::{
    depth::{levels, rest_book},
    http::{self, MAX_RESPONSE_BYTES},
    normalize::{Ohlcv, Receipt, candle, exact_decimal, page_backward, rest_final},
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{
    Candle, FeedState, Funding, FundingKind, Instrument, MarketType, OrderBook, Source, Timeframe,
    Transport, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError,
    Series,
    book::{BookSnapshot, BookUpdate, SequenceRule},
    books::{BookCapabilities, BookPort, BookStream},
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

/// Largest number of bars one `candleSnapshot` request returns.
const PAGE: u64 = 5_000;
/// Levels per side that `l2Book` publishes.
const BOOK_LEVELS: usize = 20;
/// Application heartbeat; the venue closes connections silent for 60 s.
const PING: &str = r#"{"method":"ping"}"#;
/// Period between application heartbeats.
const PING_EVERY: Duration = Duration::from_secs(30);
/// Longest silence tolerated; heartbeat replies keep a quiet channel alive.
const IDLE: Duration = Duration::from_secs(65);
/// Funding is paid every hour on the hour.
const HOUR_MS: u64 = 3_600_000;
/// History, funding and snapshot provenance label.
const REST: Source = Source::new(Venue::Hyperliquid, Transport::Rest);
/// Stream provenance label.
const WS: Source = Source::new(Venue::Hyperliquid, Transport::WebSocket);
/// Native intervals on the shared UTC grid, as served by the Python adapter.
const TIMEFRAMES: &[Timeframe] = &[
    Timeframe::Minute,
    Timeframe::ThreeMinutes,
    Timeframe::FiveMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::ThirtyMinutes,
    Timeframe::Hour,
    Timeframe::TwoHours,
    Timeframe::FourHours,
    Timeframe::TwelveHours,
    Timeframe::Day,
];

/// Public Hyperliquid REST origin and WebSocket URL.
#[derive(Clone)]
pub struct HyperliquidEndpoints {
    /// HTTP origin serving `POST /info`.
    pub rest: String,
    /// Public WebSocket URL.
    pub ws: String,
}

impl Default for HyperliquidEndpoints {
    /// Uses the public mainnet endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.hyperliquid.xyz".into(),
            ws: "wss://api.hyperliquid.xyz/ws".into(),
        }
    }
}

/// Bounded `POST /info` client shared by history and live confirmation.
#[derive(Clone)]
struct Info {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Full `/info` URL.
    url: String,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

impl Info {
    /// Posts `body` and returns the HTTP status and at most 2 MiB of body.
    async fn post(&self, body: &Value) -> Result<http::Reply, MarketError> {
        http::send(self.http.post(&self.url).json(body), MAX_RESPONSE_BYTES).await
    }

    /// Requests the bars of `series` opening in `[start, end)`.
    async fn candles(
        &self,
        series: &Series,
        start: u64,
        end: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let body = json!({"type": "candleSnapshot", "req": {
            "coin": coin(&series.instrument)?,
            "interval": interval(series.timeframe)?,
            "startTime": start,
            "endTime": end - 1,
        }});
        let reply = self.post(&body).await?;
        parse_candles(reply.status, &reply.body, series, self.clock.now_ms())
    }
}

/// Converts Hyperliquid candles, funding and books to Joseph v1 objects.
pub struct Hyperliquid {
    /// REST client.
    info: Info,
    /// Configured venue endpoints.
    endpoints: HyperliquidEndpoints,
}

/// Longest coin name accepted, on the main dex or after a HIP-3 dex.
const MAX_COIN: usize = 32;
/// Longest HIP-3 dex name accepted.
const MAX_DEX: usize = 16;

/// Returns the native coin of a Hyperliquid perpetual `instrument`: the
/// main-dex coin (`BTC`) or `{dex}:{COIN}` for a HIP-3 `{dex}/{COIN}` ID.
/// Returns InvalidRequest for other venues or market types and for names
/// other than 1–32 ASCII letters and digits, optionally preceded by a dex of
/// 1–16 lowercase ASCII letters and digits and a slash.
pub(crate) fn coin(instrument: &Instrument) -> Result<String, MarketError> {
    let id = instrument.venue_market_id();
    let (dex, name) = match id.split_once('/') {
        Some((dex, name)) => (Some(dex), name),
        None => (None, id),
    };
    let name_ok = !name.is_empty()
        && name.len() <= MAX_COIN
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric());
    let dex_ok = dex.is_none_or(|dex| {
        !dex.is_empty()
            && dex.len() <= MAX_DEX
            && dex
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    });
    if instrument.venue() != Venue::Hyperliquid
        || instrument.market_type() != MarketType::Perp
        || !name_ok
        || !dex_ok
    {
        return Err(MarketError::InvalidRequest("invalid Hyperliquid market ID"));
    }
    Ok(match dex {
        Some(dex) => format!("{dex}:{name}"),
        None => name.to_owned(),
    })
}

/// Returns the `metaAndAssetCtxs` request of the dex listing `instrument`:
/// the main dex sends no `dex` parameter, a HIP-3 coin names its dex.
pub(crate) fn contexts_request(instrument: &Instrument) -> Value {
    match instrument.venue_market_id().split_once('/') {
        Some((dex, _)) => json!({"type": "metaAndAssetCtxs", "dex": dex}),
        None => json!({"type": "metaAndAssetCtxs"}),
    }
}

/// Returns Hyperliquid's interval token for `timeframe`, or InvalidRequest.
fn interval(timeframe: Timeframe) -> Result<&'static str, MarketError> {
    Ok(match timeframe {
        Timeframe::Minute => "1m",
        Timeframe::ThreeMinutes => "3m",
        Timeframe::FiveMinutes => "5m",
        Timeframe::FifteenMinutes => "15m",
        Timeframe::ThirtyMinutes => "30m",
        Timeframe::Hour => "1h",
        Timeframe::TwoHours => "2h",
        Timeframe::FourHours => "4h",
        Timeframe::TwelveHours => "12h",
        Timeframe::Day => "1d",
        Timeframe::SixHours | Timeframe::EightHours | Timeframe::Week | Timeframe::Month => {
            return Err(MarketError::InvalidRequest(
                "timeframe is not offered by the venue",
            ));
        }
    })
}

impl Hyperliquid {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: HyperliquidEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            info: Info {
                http: http::client()?,
                url: format!("{}/info", endpoints.rest.trim_end_matches('/')),
                clock,
            },
            endpoints,
        })
    }

    /// Returns the predicted hourly funding of `instrument`, due at the next
    /// full hour. Returns InvalidRequest for a coin outside the universe.
    pub async fn funding(&self, instrument: &Instrument) -> Result<Funding, MarketError> {
        coin(instrument)?;
        let reply = self.info.post(&contexts_request(instrument)).await?;
        if reply.status != 200 {
            return Err(MarketError::Unavailable);
        }
        parse_funding(&reply.body, instrument, self.info.clock.now_ms())
    }

    /// Pages `window` backwards in requests of at most 5,000 bars.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        page_backward(&window, PAGE, |start, end, _| {
            self.info.candles(series, start, end)
        })
        .await
    }

    /// Subscribes to the `candle` channel of `series` and confirms each bar
    /// over REST once a later bar starts.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        let coin = coin(&series.instrument)?;
        let subscribe = json!({"method": "subscribe", "subscription": {
            "type": "candle", "coin": coin, "interval": interval(series.timeframe)?,
        }});
        let mut frames = ws::open(ws::Channel {
            url: self.endpoints.ws.clone(),
            subscribe: Some(subscribe.to_string()),
            keepalive: Some((PING, PING_EVERY)),
            idle: IDLE,
        })
        .await?;
        let info = self.info.clone();
        Ok(Box::pin(async_stream::try_stream! {
            let mut forming: Option<Candle> = None;
            while let Some(frame) = frames.next().await {
                for bar in parse_candle_frame(&frame?, &series, &coin, info.clock.now_ms())? {
                    if let Some(last) = forming.take() {
                        if bar.start_ms < last.start_ms {
                            forming = Some(last);
                            continue;
                        }
                        if bar.start_ms > last.start_ms {
                            let confirmed = info.candles(&series, last.start_ms, last.end_ms).await?;
                            for closed in confirmed {
                                yield closed;
                            }
                        }
                    }
                    forming = Some(bar.clone());
                    yield bar;
                }
            }
        }))
    }

    /// Fetches the REST `l2Book` of `instrument`, keeping `depth` levels per side.
    async fn rest_book(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> Result<OrderBook, MarketError> {
        let coin = coin(&instrument)?;
        let reply = self
            .info
            .post(&json!({"type": "l2Book", "coin": coin}))
            .await?;
        let now_ms = self.info.clock.now_ms();
        let snapshot = parse_book_reply(reply.status, &reply.body, &coin, now_ms)?;
        Ok(rest_book(&instrument, REST, snapshot, depth))
    }

    /// Subscribes to the `l2Book` channel of `instrument`.
    async fn open_book(&self, instrument: Instrument) -> Result<BookStream, MarketError> {
        let coin = coin(&instrument)?;
        let subscribe =
            json!({"method": "subscribe", "subscription": {"type": "l2Book", "coin": coin}});
        let mut frames = ws::open(ws::Channel {
            url: self.endpoints.ws.clone(),
            subscribe: Some(subscribe.to_string()),
            keepalive: Some((PING, PING_EVERY)),
            idle: IDLE,
        })
        .await?;
        let clock = self.info.clock.clone();
        Ok(Box::pin(async_stream::try_stream! {
            while let Some(frame) = frames.next().await {
                if let Some(update) = parse_book_frame(&frame?, &coin, clock.now_ms())? {
                    yield update;
                }
            }
        }))
    }
}

impl MarketDataPort for Hyperliquid {
    /// Serves main-dex and HIP-3 perpetual IDs at the grid-aligned native intervals.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        coin(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: PAGE,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Reports live REST provenance for Hyperliquid history.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, REST)
    }

    /// Returns candle history for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(self.fetch(window))
    }

    /// Opens and returns the candle stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }
}

impl BookPort for Hyperliquid {
    /// Serves 20-level snapshot books of main-dex and HIP-3 perpetuals.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        coin(instrument)?;
        Ok(BookCapabilities {
            rule: SequenceRule::SnapshotsOnly,
            live_depth: BOOK_LEVELS,
            snapshot_depth: BOOK_LEVELS,
            live_source: WS,
        })
    }

    /// Fetches the REST book of `instrument` with at most `depth` levels per side.
    fn book_snapshot(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> BoxFuture<'_, Result<OrderBook, MarketError>> {
        Box::pin(self.rest_book(instrument, depth))
    }

    /// Opens the `l2Book` stream of `instrument`.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(self.open_book(instrument))
    }
}

/// One candle row; `T` is the inclusive end.
#[derive(Deserialize)]
struct Row {
    /// Inclusive start in UTC milliseconds.
    t: u64,
    /// Inclusive end in UTC milliseconds.
    #[serde(rename = "T")]
    end: u64,
    /// Coin name.
    s: String,
    /// Interval token.
    i: String,
    /// Opening price.
    o: String,
    /// Latest or closing price.
    c: String,
    /// Highest price.
    h: String,
    /// Lowest price.
    l: String,
    /// Base volume.
    v: String,
    /// Count of trades.
    n: u64,
}

impl Row {
    /// Converts the row to a `series` candle with `receipt` metadata.
    /// Returns Unavailable for another coin or interval or malformed values.
    fn into_candle(self, series: &Series, receipt: Receipt) -> Result<Candle, MarketError> {
        if self.s != coin(&series.instrument)? || self.i != interval(series.timeframe)? {
            return Err(MarketError::Unavailable);
        }
        candle(
            series,
            Ohlcv {
                start_ms: self.t,
                end_ms: Some(self.end.checked_add(1).ok_or(MarketError::Unavailable)?),
                open: exact_decimal(&self.o)?,
                high: exact_decimal(&self.h)?,
                low: exact_decimal(&self.l)?,
                close: exact_decimal(&self.c)?,
                base_volume: exact_decimal(&self.v)?,
                quote_turnover: None,
                trade_count: Some(self.n),
            },
            receipt,
        )
    }
}

/// Parses a `candleSnapshot` reply with HTTP `status` and `body` for
/// `series` at receipt time `now_ms` into ascending candles. HTTP 400 and
/// 422 reject the request and return InvalidRequest; other failures and
/// malformed rows return Unavailable.
pub(crate) fn parse_candles(
    status: u16,
    body: &[u8],
    series: &Series,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    match status {
        200 => {}
        400 | 422 => {
            return Err(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ));
        }
        _ => return Err(MarketError::Unavailable),
    }
    let rows: Vec<Row> = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let mut candles = rows
        .into_iter()
        .map(|row| {
            let end_ms = series
                .timeframe
                .end_of(row.t)
                .ok_or(MarketError::Unavailable)?;
            row.into_candle(
                series,
                Receipt {
                    source: REST,
                    feed_state: FeedState::Live,
                    received_at_ms: now_ms,
                    event_ts_ms: None,
                    is_final: rest_final(end_ms, now_ms),
                },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    candles.sort_by_key(|candle| candle.start_ms);
    candles.dedup_by_key(|candle| candle.start_ms);
    Ok(candles)
}

/// WebSocket message: a channel push, a subscription reply, a pong or an error.
#[derive(Deserialize)]
struct Frame {
    /// Channel such as `candle`, `l2Book`, `pong` or `error`.
    channel: Option<String>,
    /// Channel payload.
    data: Option<Value>,
}

/// Decodes `raw` as a frame; an `error` channel returns Unavailable.
fn frame(raw: &str) -> Result<Frame, MarketError> {
    let frame: Frame = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if frame.channel.as_deref() == Some("error") {
        return Err(MarketError::Unavailable);
    }
    Ok(frame)
}

/// Parses a WebSocket text `raw` for `series` and `coin` at receipt time
/// `now_ms` into forming candles. Replies, pongs and other coins or
/// intervals return no candles; an error or malformed push returns Unavailable.
pub(crate) fn parse_candle_frame(
    raw: &str,
    series: &Series,
    coin: &str,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let frame = frame(raw)?;
    if frame.channel.as_deref() != Some("candle") {
        return Ok(Vec::new());
    }
    let rows = match frame.data.ok_or(MarketError::Unavailable)? {
        Value::Array(rows) => rows,
        row => vec![row],
    };
    let token = interval(series.timeframe)?;
    let mut candles = Vec::new();
    for row in rows {
        let row: Row = serde_json::from_value(row).map_err(|_| MarketError::Unavailable)?;
        if row.s != coin || row.i != token {
            continue;
        }
        candles.push(row.into_candle(
            series,
            Receipt {
                source: WS,
                feed_state: FeedState::Live,
                received_at_ms: now_ms,
                event_ts_ms: None,
                is_final: false,
            },
        )?);
    }
    candles.sort_by_key(|candle| candle.start_ms);
    Ok(candles)
}

/// One `l2Book` level.
#[derive(Deserialize)]
struct BookRow {
    /// Price.
    px: String,
    /// Resting size in the base asset.
    sz: String,
}

/// An `l2Book` REST reply or WebSocket payload.
#[derive(Deserialize)]
struct L2Book {
    /// Coin name.
    coin: String,
    /// Venue time in UTC milliseconds.
    time: Option<u64>,
    /// Bids then asks, best first.
    levels: (Vec<BookRow>, Vec<BookRow>),
}

impl L2Book {
    /// Converts the book of `coin` to a snapshot received at `now_ms`.
    /// Returns Unavailable for another coin or malformed levels.
    fn snapshot(self, coin: &str, now_ms: u64) -> Result<BookSnapshot, MarketError> {
        if self.coin != coin {
            return Err(MarketError::Unavailable);
        }
        let side = |rows: Vec<BookRow>| {
            levels(
                &rows
                    .into_iter()
                    .map(|row| (row.px, row.sz))
                    .collect::<Vec<_>>(),
            )
        };
        Ok(BookSnapshot {
            bids: side(self.levels.0)?,
            asks: side(self.levels.1)?,
            sequence: None,
            venue_ts_ms: self.time.unwrap_or(now_ms),
            received_at_ms: now_ms,
            checksum: None,
        })
    }
}

/// Parses a REST `l2Book` reply with HTTP `status` and `body` for `coin`
/// received at `now_ms`. HTTP 400 and 422 return InvalidRequest; other
/// failures, another coin and malformed levels return Unavailable.
pub(crate) fn parse_book_reply(
    status: u16,
    body: &[u8],
    coin: &str,
    now_ms: u64,
) -> Result<BookSnapshot, MarketError> {
    match status {
        200 => {}
        400 | 422 => {
            return Err(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ));
        }
        _ => return Err(MarketError::Unavailable),
    }
    let book: L2Book = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    book.snapshot(coin, now_ms)
}

/// Parses a WebSocket text `raw` for `coin` at receipt time `now_ms` into a
/// book snapshot. Replies, pongs and other channels or coins return None;
/// an error or malformed push returns Unavailable.
pub(crate) fn parse_book_frame(
    raw: &str,
    coin: &str,
    now_ms: u64,
) -> Result<Option<BookUpdate>, MarketError> {
    let frame = frame(raw)?;
    if frame.channel.as_deref() != Some("l2Book") {
        return Ok(None);
    }
    let book: L2Book = serde_json::from_value(frame.data.ok_or(MarketError::Unavailable)?)
        .map_err(|_| MarketError::Unavailable)?;
    if book.coin != coin {
        return Ok(None);
    }
    Ok(Some(BookUpdate::Snapshot(book.snapshot(coin, now_ms)?)))
}

/// Universe entry of `metaAndAssetCtxs`.
#[derive(Deserialize)]
struct Asset {
    /// Coin name.
    name: String,
}

/// Universe metadata of `metaAndAssetCtxs`.
#[derive(Deserialize)]
struct Meta {
    /// Assets aligned with the contexts.
    universe: Vec<Asset>,
}

/// Asset context of `metaAndAssetCtxs`.
#[derive(Deserialize)]
struct AssetContext {
    /// Predicted hourly funding rate.
    funding: String,
}

/// Parses a `metaAndAssetCtxs` `body` into the predicted funding of
/// `instrument` at `now_ms`, due at the next full hour. Returns InvalidRequest
/// for a coin outside the universe and Unavailable for malformed data.
pub(crate) fn parse_funding(
    body: &[u8],
    instrument: &Instrument,
    now_ms: u64,
) -> Result<Funding, MarketError> {
    let coin = coin(instrument)?;
    let (meta, contexts): (Meta, Vec<AssetContext>) =
        serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let context = meta
        .universe
        .iter()
        .zip(&contexts)
        .find_map(|(asset, context)| (asset.name == coin).then_some(context))
        .ok_or(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        ))?;
    let rate = exact_decimal(&context.funding)?;
    let next_hour = (now_ms / HOUR_MS + 1) * HOUR_MS;
    Ok(Funding {
        instrument_id: instrument.clone(),
        rate,
        interval_hours: 1,
        normalized_8h_pct: (rate * Decimal::from(800)).normalize(),
        kind: FundingKind::Predicted,
        effective_time_ms: next_hour,
        next_funding_ms: Some(next_hour),
        source: REST,
        as_of_ms: now_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Directory of the Joseph captures shared with the Python adapter.
    macro_rules! capture {
        ($name:literal) => {
            include_str!(concat!(
                "../../../joseph-market-engine/fixtures/venues/hyperliquid/",
                $name
            ))
        };
    }

    /// Builds the series `id` at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Keeps main-dex `hyperliquid:perp:{coin}` IDs, maps HIP-3
    /// `hyperliquid:perp:{dex}/{COIN}` IDs to `{dex}:{COIN}` and rejects others.
    #[test]
    fn resolves_main_dex_and_hip3_coins() {
        for (id, native) in [
            ("hyperliquid:perp:BTC", "BTC"),
            ("hyperliquid:perp:kPEPE", "kPEPE"),
            ("hyperliquid:perp:xyz/TSLA", "xyz:TSLA"),
            ("hyperliquid:perp:xyz/XYZ100", "xyz:XYZ100"),
            ("hyperliquid:perp:km/kTEST", "km:kTEST"),
        ] {
            assert_eq!(coin(&id.parse().unwrap()).unwrap(), native);
        }
        for id in [
            "hyperliquid:spot:BTC",
            "hyperliquid:perp:xyz_TSLA",
            "hyperliquid:perp:BTC-USD",
            "hyperliquid:perp:xyz/",
            "hyperliquid:perp:/TSLA",
            "hyperliquid:perp:XYZ/TSLA",
            "hyperliquid:perp:xyz/TS-LA",
            "hyperliquid:perp:xyz/TSLA/X",
            "hyperliquid:perp:abcdefghijklmnopq/TSLA",
            "binance:perp:BTC",
        ] {
            assert!(matches!(
                coin(&id.parse().unwrap()),
                Err(MarketError::InvalidRequest(_))
            ));
        }
        assert!(interval(Timeframe::Week).is_err());
        assert!(interval(Timeframe::SixHours).is_err());
        assert_eq!(interval(Timeframe::TwelveHours).unwrap(), "12h");
    }

    /// Parses the captured `candleSnapshot` reply into ascending final bars.
    #[test]
    fn parses_captured_candles() {
        let five = series("hyperliquid:perp:BTC", Timeframe::FiveMinutes);
        let candles = parse_candles(
            200,
            capture!("candles_5m.json").as_bytes(),
            &five,
            1_795_277_700_000,
        )
        .unwrap();
        assert!(!candles.is_empty());
        assert_eq!(candles[0].start_ms, 1_795_276_500_000);
        assert_eq!(candles[0].end_ms, 1_795_276_800_000);
        assert_eq!(candles[0].open.to_string(), "59907");
        assert_eq!(candles[0].base_volume.to_string(), "67.57055");
        assert_eq!(candles[0].trade_count, Some(875));
        assert!(candles[0].is_final);
        assert_eq!(candles[0].source.to_string(), "hyperliquid.rest");
        assert!(
            candles
                .windows(2)
                .all(|pair| pair[0].start_ms < pair[1].start_ms)
        );
        let daily = series("hyperliquid:perp:BTC", Timeframe::Day);
        let days = parse_candles(
            200,
            capture!("candles_1d.json").as_bytes(),
            &daily,
            u64::MAX / 2,
        )
        .unwrap();
        assert!(
            days.iter()
                .all(|bar| bar.is_final && bar.end_ms - bar.start_ms == 86_400_000)
        );
    }

    /// Rejects mismatched intervals, malformed rows and failed replies.
    #[test]
    fn maps_candle_failures() {
        let series = series("hyperliquid:perp:BTC", Timeframe::Minute);
        assert!(matches!(
            parse_candles(200, capture!("candles_5m.json").as_bytes(), &series, 0),
            Err(MarketError::Unavailable)
        ));
        assert!(matches!(
            parse_candles(422, b"Failed to deserialize the JSON body", &series, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_candles(500, b"null", &series, 0),
            Err(MarketError::Unavailable)
        ));
        let bad = br#"[{"t":60000,"T":119999,"s":"BTC","i":"1m","o":"1e3","c":"1","h":"1","l":"1","v":"1","n":1}]"#;
        assert!(matches!(
            parse_candles(200, bad, &series, 0),
            Err(MarketError::Unavailable)
        ));
        let off_grid = br#"[{"t":60000,"T":120000,"s":"BTC","i":"1m","o":"1","c":"1","h":"1","l":"1","v":"1","n":1}]"#;
        assert!(matches!(
            parse_candles(200, off_grid, &series, 0),
            Err(MarketError::Unavailable)
        ));
    }

    /// Parses the captured `candle` push as a forming bar and ignores the reply.
    #[test]
    fn parses_captured_candle_frames() {
        let capture: Value = serde_json::from_str(capture!("ws_kline_1m.json")).unwrap();
        let frames: Vec<&str> = capture["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| frame.as_str().unwrap())
            .collect();
        let series = series("hyperliquid:perp:BTC", Timeframe::Minute);
        let now = capture["captured_at_ms"].as_u64().unwrap();
        assert!(
            parse_candle_frame(frames[0], &series, "BTC", now)
                .unwrap()
                .is_empty()
        );
        let forming = parse_candle_frame(frames[1], &series, "BTC", now).unwrap();
        assert_eq!(forming.len(), 1);
        assert_eq!(forming[0].start_ms, 1_795_277_340_000);
        assert_eq!(forming[0].close.to_string(), "59808");
        assert!(!forming[0].is_final);
        assert_eq!(forming[0].source.to_string(), "hyperliquid.ws");
        assert!(
            parse_candle_frame(frames[1], &series, "ETH", now)
                .unwrap()
                .is_empty()
        );
        assert!(
            parse_candle_frame(r#"{"channel":"pong"}"#, &series, "BTC", now)
                .unwrap()
                .is_empty()
        );
        assert!(
            parse_candle_frame(r#"{"channel":"error","data":"bad"}"#, &series, "BTC", now).is_err()
        );
        assert!(parse_candle_frame("not json", &series, "BTC", now).is_err());
    }

    /// Parses the captured REST `l2Book` into a sorted 20-level book.
    #[test]
    fn parses_captured_l2_book() {
        let book: L2Book = serde_json::from_str(capture!("l2_book.json")).unwrap();
        let snapshot = book.snapshot("BTC", 1_795_277_400_000).unwrap();
        let instrument: Instrument = "hyperliquid:perp:BTC".parse().unwrap();
        let view = rest_book(&instrument, REST, snapshot, 5);
        assert_eq!(view.depth, 5);
        assert_eq!(view.bids[0].0.to_string(), "59780");
        assert_eq!(view.bids[0].1.to_string(), "0.06559");
        assert!(view.bids[0].0 < view.asks[0].0);
        assert!(!view.stale);
        assert_eq!(view.venue_sequence, None);
        assert_eq!(view.source.to_string(), "hyperliquid.rest");
    }

    /// Parses synthetic `l2Book` pushes and ignores replies and other coins.
    #[test]
    fn parses_book_frames() {
        let frames: Vec<String> =
            serde_json::from_str(include_str!("../fixtures/hyperliquid/ws_l2_book.json")).unwrap();
        assert!(parse_book_frame(&frames[0], "BTC", 1).unwrap().is_none());
        let Some(BookUpdate::Snapshot(snapshot)) =
            parse_book_frame(&frames[1], "BTC", 1_700_000_000_100).unwrap()
        else {
            panic!("expected a snapshot");
        };
        assert_eq!(snapshot.venue_ts_ms, 1_700_000_000_000);
        assert_eq!(snapshot.received_at_ms, 1_700_000_000_100);
        assert_eq!(snapshot.bids.len(), 3);
        assert_eq!(snapshot.asks[0].0.to_string(), "37001");
        assert!(parse_book_frame(&frames[2], "BTC", 1).unwrap().is_some());
        assert!(parse_book_frame(&frames[1], "ETH", 1).unwrap().is_none());
        assert!(
            parse_book_frame(r#"{"channel":"pong"}"#, "BTC", 1)
                .unwrap()
                .is_none()
        );
        assert!(
            parse_book_frame(
                r#"{"channel":"error","data":"Invalid subscription"}"#,
                "BTC",
                1
            )
            .is_err()
        );
        assert!(
            parse_book_frame(
                r#"{"channel":"l2Book","data":{"coin":"BTC","levels":[]}}"#,
                "BTC",
                1
            )
            .is_err()
        );
    }

    /// Reads the predicted hourly funding from the captured asset contexts.
    #[test]
    fn parses_captured_funding() {
        let body = capture!("meta_and_asset_ctxs.json").as_bytes();
        let instrument: Instrument = "hyperliquid:perp:BTC".parse().unwrap();
        let funding = parse_funding(body, &instrument, 1_795_277_400_000).unwrap();
        let contexts: Value = serde_json::from_slice(body).unwrap();
        let rate = contexts[1][0]["funding"].as_str().unwrap();
        assert_eq!(funding.rate, exact_decimal(rate).unwrap());
        assert_eq!(
            funding.normalized_8h_pct,
            (funding.rate * Decimal::from(800)).normalize()
        );
        assert_eq!(funding.effective_time_ms, 1_795_280_400_000);
        assert_eq!(funding.next_funding_ms, Some(1_795_280_400_000));
        assert_eq!(funding.kind, FundingKind::Predicted);
        let unknown: Instrument = "hyperliquid:perp:DOGE".parse().unwrap();
        assert!(matches!(
            parse_funding(body, &unknown, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(parse_funding(b"[]", &instrument, 0).is_err());
    }

    /// Reads HIP-3 funding from the dex's own contexts, keyed by `dex:COIN`.
    #[test]
    fn parses_hip3_funding_per_dex() {
        let tsla: Instrument = "hyperliquid:perp:xyz/TSLA".parse().unwrap();
        assert_eq!(
            contexts_request(&tsla),
            json!({"type": "metaAndAssetCtxs", "dex": "xyz"})
        );
        assert_eq!(
            contexts_request(&"hyperliquid:perp:BTC".parse().unwrap()),
            json!({"type": "metaAndAssetCtxs"})
        );
        let body = capture!("meta_and_asset_ctxs_xyz.json").as_bytes();
        let funding = parse_funding(body, &tsla, 1_795_277_400_000).unwrap();
        assert_eq!(funding.rate.to_string(), "0.0000125");
        assert_eq!(funding.instrument_id, tsla);
        assert_eq!(funding.next_funding_ms, Some(1_795_280_400_000));
        let main: Instrument = "hyperliquid:perp:TSLA".parse().unwrap();
        assert!(matches!(
            parse_funding(body, &main, 0),
            Err(MarketError::InvalidRequest(_))
        ));
    }

    /// Matches HIP-3 candle and book pushes by their native `dex:COIN` name.
    #[test]
    fn parses_hip3_frames_by_native_name() {
        let series = series("hyperliquid:perp:xyz/TSLA", Timeframe::Minute);
        let row = json!({"t": 60_000, "T": 119_999, "s": "xyz:TSLA", "i": "1m", "o": "431",
                         "c": "432", "h": "433", "l": "430", "v": "12.5", "n": 4});
        let push = json!({"channel": "candle", "data": row}).to_string();
        let bars = parse_candle_frame(&push, &series, "xyz:TSLA", 1).unwrap();
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].close.to_string(), "432");
        let rest = parse_candles(
            200,
            Value::Array(vec![row]).to_string().as_bytes(),
            &series,
            1,
        )
        .unwrap();
        assert_eq!(rest[0].instrument_id, series.instrument);
        let book = json!({"channel": "l2Book", "data": {"coin": "xyz:TSLA", "time": 5,
            "levels": [[{"px": "431", "sz": "2", "n": 1}], [{"px": "432", "sz": "3", "n": 1}]]}});
        assert!(
            parse_book_frame(&book.to_string(), "xyz:TSLA", 6)
                .unwrap()
                .is_some()
        );
        assert!(
            parse_book_frame(&book.to_string(), "TSLA", 6)
                .unwrap()
                .is_none()
        );
    }

    /// Decodes the `l2Book` pushes of one coin for the fixture replay.
    struct FixtureDecoder {
        /// Native coin.
        coin: String,
    }

    impl crate::depth::Decode for FixtureDecoder {
        /// Converts one push into a snapshot.
        fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError> {
            Ok(parse_book_frame(raw, &self.coin, now_ms)?
                .into_iter()
                .collect())
        }
    }

    /// Replays the shared Hyperliquid fixtures.
    #[test]
    fn replays_shared_fixtures() {
        for (name, case) in crate::depth::fixtures::cases("hyperliquid") {
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            let coin = coin(&instrument).unwrap();
            let mut decoder = FixtureDecoder { coin: coin.clone() };
            crate::depth::fixtures::replay(
                &name,
                &case,
                &mut decoder,
                &|status, body, now_ms| parse_book_reply(status, body, &coin, now_ms),
                SequenceRule::SnapshotsOnly,
                BOOK_LEVELS,
            );
        }
    }
}
