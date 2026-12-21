// SPDX-License-Identifier: MIT
//! Lighter (zkLighter mainnet) public perpetual candles with REST polling.
//!
//! Joseph IDs use the order-book symbol, such as `lighter:perp:BTC`. The
//! adapter resolves the symbol to Lighter's numeric `market_id` and its
//! published price and size decimals through `GET /api/v1/orderBooks`, then
//! reads `GET /api/v1/candles`. Candle values are JSON doubles, so they are
//! parsed from their exact text and rounded half-to-even to the market's
//! decimals (quote turnover to USDC's six). Lighter's candle channel is not
//! wired, as in the Market service, so live bars poll the same endpoint and
//! report `POLL`. [Lighter candles](https://docs.lighter.xyz/api/candlesticks/candles.md)
//! · [Lighter order books](https://docs.lighter.xyz/api)
//! · [Lighter rate limits](https://docs.lighter.xyz/developers/reference/rate-limits.md)

use crate::{
    http::{self, MAX_RESPONSE_BYTES},
    normalize::{Ohlcv, Receipt, candle, number_decimal, page_backward, rest_final},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError, Series,
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Number;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::Mutex;

/// Most candles one `candles` request returns.
const PAGE: u64 = 500;
/// Default delay between live polls. A standard account may send 60 REST
/// requests per rolling minute.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Decimals of USDC, the quote and settlement asset of every perpetual.
const QUOTE_DECIMALS: u32 = 6;
/// Largest decimal count accepted from order-book metadata.
const MAX_DECIMALS: u32 = 18;
/// Age after which the order-book catalog is reloaded.
const CATALOG_TTL_MS: u64 = 3_600_000;
/// Age after which an unknown symbol triggers a catalog reload.
const MISS_RELOAD_MS: u64 = 60_000;
/// Longest native symbol accepted in a Joseph ID.
const MAX_SYMBOL_LEN: usize = 32;
/// Provenance label for history and polled bars.
const REST: Source = Source::new(Venue::Lighter, Transport::Rest);
/// Resolutions Lighter publishes, all on the shared UTC grid.
const TIMEFRAMES: &[Timeframe] = &[
    Timeframe::Minute,
    Timeframe::FiveMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::ThirtyMinutes,
    Timeframe::Hour,
    Timeframe::FourHours,
    Timeframe::TwelveHours,
    Timeframe::Day,
];

/// Public Lighter REST origin and read-only trade stream.
pub struct LighterEndpoints {
    /// HTTP origin serving `/api/v1/orderBooks` and `/api/v1/candles`.
    pub rest: String,
    /// Public read-only WebSocket URL serving the trade channel; see the
    /// module docs of `lighter_trades` for the regional note.
    pub ws: String,
}

impl Default for LighterEndpoints {
    /// Uses the public mainnet endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://mainnet.zklighter.elliot.ai".into(),
            ws: "wss://mainnet.zklighter.elliot.ai/stream?readonly=true".into(),
        }
    }
}

/// Converts Lighter candles to Joseph candles and polls for live bars.
pub struct Lighter {
    /// REST transport shared with live polling streams.
    pub(crate) rest: Arc<Rest>,
    /// Delay between live polls.
    poll_interval: Duration,
}

/// Native identity and precision of one perpetual order book.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MarketMeta {
    /// Numeric `market_id` used by the candle endpoint.
    pub(crate) market_id: u64,
    /// Published price decimals.
    price_decimals: u32,
    /// Published base-size decimals.
    size_decimals: u32,
}

/// Perpetual order books by symbol, with their load time.
struct Catalog {
    /// UTC epoch milliseconds of the load.
    loaded_ms: u64,
    /// Metadata keyed by native symbol.
    markets: HashMap<String, MarketMeta>,
}

/// REST transport, receipt clock and cached order-book catalog.
pub(crate) struct Rest {
    /// Shared bounded HTTP client.
    pub(crate) http: reqwest::Client,
    /// Configured venue endpoints.
    pub(crate) endpoints: LighterEndpoints,
    /// UTC receipt clock.
    pub(crate) clock: Arc<dyn Clock>,
    /// Lazily loaded catalog; the lock also serializes reloads.
    catalog: Mutex<Option<Catalog>>,
}

/// Returns the order-book symbol of `instrument` after checking that it is a
/// Lighter perpetual with 1–32 ASCII letters or digits. Others return
/// InvalidRequest.
pub(crate) fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    if instrument.venue() == Venue::Lighter
        && instrument.market_type() == MarketType::Perp
        && id.len() <= MAX_SYMBOL_LEN
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest("invalid Lighter market ID"))
    }
}

/// Returns Lighter's resolution token for `timeframe`, if it publishes one.
fn resolution(timeframe: Timeframe) -> Option<&'static str> {
    Some(match timeframe {
        Timeframe::Minute => "1m",
        Timeframe::FiveMinutes => "5m",
        Timeframe::FifteenMinutes => "15m",
        Timeframe::ThirtyMinutes => "30m",
        Timeframe::Hour => "1h",
        Timeframe::FourHours => "4h",
        Timeframe::TwelveHours => "12h",
        Timeframe::Day => "1d",
        _ => return None,
    })
}

impl Lighter {
    /// Builds a reusable HTTP client for `endpoints`, timestamps data using
    /// `clock` and polls live bars every `poll_interval`. Returns Unavailable
    /// if the HTTP client cannot initialize.
    pub fn new(
        endpoints: LighterEndpoints,
        clock: Arc<dyn Clock>,
        poll_interval: Duration,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            rest: Arc::new(Rest {
                http: http::client()?,
                endpoints,
                clock,
                catalog: Mutex::new(None),
            }),
            poll_interval,
        })
    }

    /// Pages `window` backwards in requests of at most 500 candles.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        let meta = self.rest.meta(symbol(&series.instrument)?).await?;
        page_backward(&window, PAGE, |start, end, bars| {
            self.rest
                .page(series, meta, start, end, bars, FeedState::Live)
        })
        .await
    }

    /// Returns a stream that polls the previous and current bars of `series`
    /// every poll interval. A failed poll ends the stream with its error, so
    /// the market application backfills and retries.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        let meta = self.rest.meta(symbol(&series.instrument)?).await?;
        let rest = self.rest.clone();
        let interval = self.poll_interval;
        Ok(Box::pin(async_stream::try_stream! {
            loop {
                let timeframe = series.timeframe;
                let current = timeframe
                    .floor(rest.clock.now_ms())
                    .ok_or(MarketError::Unavailable)?;
                let start = timeframe.shift(current, -1).unwrap_or(current);
                let end = timeframe.end_of(current).ok_or(MarketError::Unavailable)?;
                for candle in rest.page(&series, meta, start, end, 2, FeedState::Poll).await? {
                    yield candle;
                }
                tokio::time::sleep(interval).await;
            }
        }))
    }
}

impl Rest {
    /// Returns the metadata of perpetual `symbol`, loading the catalog when
    /// it is absent or older than an hour, or reloading it for an unknown
    /// symbol at most once a minute. An unlisted symbol returns
    /// InvalidRequest; catalog failures propagate.
    pub(crate) async fn meta(&self, symbol: &str) -> Result<MarketMeta, MarketError> {
        let mut catalog = self.catalog.lock().await;
        let now = self.clock.now_ms();
        let stale = catalog.as_ref().is_none_or(|loaded| {
            let age = now.saturating_sub(loaded.loaded_ms);
            age >= CATALOG_TTL_MS || (!loaded.markets.contains_key(symbol) && age >= MISS_RELOAD_MS)
        });
        if stale {
            let url = format!(
                "{}/api/v1/orderBooks",
                self.endpoints.rest.trim_end_matches('/')
            );
            let reply = http::send(self.http.get(url), MAX_RESPONSE_BYTES).await?;
            *catalog = Some(Catalog {
                loaded_ms: now,
                markets: parse_order_books(reply.status, &reply.body)?,
            });
        }
        catalog
            .as_ref()
            .and_then(|loaded| loaded.markets.get(symbol).copied())
            .ok_or(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ))
    }

    /// Requests up to `bars` candles of `series` in market `meta` opening in
    /// `[start, end)` and labels them with `feed_state`. Lighter treats
    /// `count_back` as a hint, so rows outside the window are dropped and
    /// only the newest `bars` are kept.
    async fn page(
        &self,
        series: &Series,
        meta: MarketMeta,
        start: u64,
        end: u64,
        bars: u64,
        feed_state: FeedState,
    ) -> Result<Vec<Candle>, MarketError> {
        let token = resolution(series.timeframe).ok_or(MarketError::InvalidRequest(
            "timeframe is not offered by the venue",
        ))?;
        let url = format!(
            "{}/api/v1/candles",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[
            ("market_id", meta.market_id.to_string()),
            ("resolution", token.to_owned()),
            ("start_timestamp", start.to_string()),
            ("end_timestamp", (end - 1).to_string()),
            ("count_back", bars.to_string()),
        ]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let mut candles = parse_candles(
            reply.status,
            &reply.body,
            series,
            meta,
            feed_state,
            self.clock.now_ms(),
        )?;
        candles.retain(|candle| candle.start_ms >= start && candle.start_ms < end);
        let excess = candles.len().saturating_sub(bars as usize);
        candles.drain(..excess);
        Ok(candles)
    }
}

impl MarketDataPort for Lighter {
    /// Serves Lighter perpetual symbols at the venue's eight resolutions,
    /// polling live bars because the candle channel is not wired.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        symbol(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: PAGE,
            live: LiveMode::Polling {
                interval: self.poll_interval,
            },
        })
    }

    /// Reports live REST provenance for Lighter history.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, REST)
    }

    /// Returns candle history for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(self.fetch(window))
    }

    /// Opens a polling stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }
}

/// Result code of any REST response.
#[derive(Deserialize)]
struct Code {
    /// 200 on success, otherwise a Lighter result code.
    code: i64,
}

/// `orderBooks` response.
#[derive(Deserialize)]
struct OrderBooks {
    /// 200 on success.
    code: i64,
    /// Every listed order book, absent on failure.
    order_books: Option<Vec<OrderBook>>,
}

/// One `orderBooks` row.
#[derive(Deserialize)]
struct OrderBook {
    /// Native symbol such as `BTC`.
    symbol: String,
    /// Numeric market identifier.
    market_id: u64,
    /// `perp` or `spot`.
    market_type: String,
    /// Published price decimals.
    supported_price_decimals: u32,
    /// Published base-size decimals.
    supported_size_decimals: u32,
}

/// Rejects HTTP `status` and envelope `code` failures. HTTP 405 is Lighter's
/// documented alternative throttle status and returns RateLimited, as does a
/// 429 result code; other failures return Unavailable.
pub(crate) fn check_status(status: u16, code: Option<i64>) -> Result<(), MarketError> {
    match (status, code) {
        (405, _) | (_, Some(429)) => Err(MarketError::RateLimited),
        (200, Some(200)) => Ok(()),
        _ => Err(MarketError::Unavailable),
    }
}

/// Reads the result code of `body`, if it has one.
pub(crate) fn envelope_code(body: &[u8]) -> Option<i64> {
    serde_json::from_slice::<Code>(body)
        .ok()
        .map(|reply| reply.code)
}

/// Parses an `orderBooks` response with HTTP `status` and `body` into
/// perpetual metadata by symbol. Spot books are skipped; throttles return
/// RateLimited and malformed data or duplicate symbols return Unavailable.
fn parse_order_books(status: u16, body: &[u8]) -> Result<HashMap<String, MarketMeta>, MarketError> {
    check_status(status, envelope_code(body))?;
    let reply: OrderBooks = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    check_status(status, Some(reply.code))?;
    let books = reply.order_books.ok_or(MarketError::Unavailable)?;
    let mut markets = HashMap::new();
    for book in books.into_iter().filter(|book| book.market_type == "perp") {
        if book.supported_price_decimals > MAX_DECIMALS
            || book.supported_size_decimals > MAX_DECIMALS
        {
            return Err(MarketError::Unavailable);
        }
        let meta = MarketMeta {
            market_id: book.market_id,
            price_decimals: book.supported_price_decimals,
            size_decimals: book.supported_size_decimals,
        };
        if markets.insert(book.symbol, meta).is_some() {
            return Err(MarketError::Unavailable);
        }
    }
    Ok(markets)
}

/// `candles` response.
#[derive(Deserialize)]
struct CandleList {
    /// 200 on success.
    code: i64,
    /// Rows; Lighter may omit the list when no bar exists.
    c: Option<Vec<Row>>,
}

/// One candle. Lighter omits zero values, so volumes default to zero.
#[derive(Deserialize)]
struct Row {
    /// Inclusive start in UTC milliseconds.
    t: u64,
    /// Opening price.
    o: Number,
    /// Highest price.
    h: Number,
    /// Lowest price.
    l: Number,
    /// Closing or latest price.
    c: Number,
    /// Base volume.
    v: Option<Number>,
    /// Quote volume in USDC.
    #[serde(rename = "V")]
    quote: Option<Number>,
}

/// Parses `raw` exactly and rounds it half-to-even to `places` decimals,
/// removing the binary floating-point residue of Lighter's doubles.
fn quantized(raw: &Number, places: u32) -> Result<Decimal, MarketError> {
    Ok(number_decimal(raw)?.round_dp(places).normalize())
}

/// Parses a candles response with HTTP `status` and `body` for `series` in
/// market `meta`, labelled with `feed_state`, at receipt time `now_ms`.
/// Throttles return RateLimited; other failures, duplicate starts and
/// malformed data return Unavailable. Rows come back ascending.
fn parse_candles(
    status: u16,
    body: &[u8],
    series: &Series,
    meta: MarketMeta,
    feed_state: FeedState,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    check_status(status, envelope_code(body))?;
    let reply: CandleList = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    check_status(status, Some(reply.code))?;
    let rows = reply.c.unwrap_or_default();
    let zero = Number::from(0);
    let mut candles = rows
        .into_iter()
        .map(|row| {
            let end_ms = series
                .timeframe
                .end_of(row.t)
                .ok_or(MarketError::Unavailable)?;
            candle(
                series,
                Ohlcv {
                    start_ms: row.t,
                    end_ms: None,
                    open: quantized(&row.o, meta.price_decimals)?,
                    high: quantized(&row.h, meta.price_decimals)?,
                    low: quantized(&row.l, meta.price_decimals)?,
                    close: quantized(&row.c, meta.price_decimals)?,
                    base_volume: quantized(row.v.as_ref().unwrap_or(&zero), meta.size_decimals)?,
                    quote_turnover: Some(quantized(
                        row.quote.as_ref().unwrap_or(&zero),
                        QUOTE_DECIMALS,
                    )?),
                    trade_count: None,
                },
                Receipt {
                    source: REST,
                    feed_state,
                    received_at_ms: now_ms,
                    event_ts_ms: None,
                    is_final: rest_final(end_ms, now_ms),
                },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    candles.sort_by_key(|candle| candle.start_ms);
    if candles
        .windows(2)
        .any(|pair| pair[0].start_ms == pair[1].start_ms)
    {
        return Err(MarketError::Unavailable);
    }
    Ok(candles)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Metadata of the fixture's BTC book.
    const BTC: MarketMeta = MarketMeta {
        market_id: 1,
        price_decimals: 1,
        size_decimals: 5,
    };

    /// Builds the series `id` at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Accepts the Market service's perpetual symbols and rejects other shapes.
    #[test]
    fn resolves_symbols_and_resolutions() {
        assert_eq!(symbol(&"lighter:perp:BTC".parse().unwrap()).unwrap(), "BTC");
        assert_eq!(
            symbol(&"lighter:perp:1000PEPE".parse().unwrap()).unwrap(),
            "1000PEPE"
        );
        for rejected in [
            "lighter:spot:BTC",
            "lighter:perp:BTC-PERP",
            "lighter:perp:BTC/USDC",
            "hyperliquid:perp:BTC",
        ] {
            assert!(matches!(
                symbol(&rejected.parse().unwrap()),
                Err(MarketError::InvalidRequest(_))
            ));
        }
        assert_eq!(resolution(Timeframe::TwelveHours), Some("12h"));
        for missing in [
            Timeframe::ThreeMinutes,
            Timeframe::TwoHours,
            Timeframe::SixHours,
            Timeframe::Week,
            Timeframe::Month,
        ] {
            assert!(resolution(missing).is_none());
        }
    }

    /// Keeps perpetual books with their market IDs and decimals.
    #[test]
    fn parses_order_book_fixture() {
        let body = include_bytes!("../fixtures/lighter/order_books.json");
        let markets = parse_order_books(200, body).unwrap();
        assert_eq!(markets.len(), 3);
        assert_eq!(markets["BTC"], BTC);
        assert_eq!(
            markets["ETH"],
            MarketMeta {
                market_id: 0,
                price_decimals: 2,
                size_decimals: 4
            }
        );
        let spot = br#"{"code":200,"order_books":[{"symbol":"ETH/USDC","market_id":2048,
            "market_type":"spot","supported_price_decimals":2,"supported_size_decimals":4}]}"#;
        assert!(parse_order_books(200, spot).unwrap().is_empty());
        assert!(matches!(
            parse_order_books(405, b""),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_order_books(200, br#"{"code":200}"#),
            Err(MarketError::Unavailable)
        ));
    }

    /// Rounds Lighter's doubles to the market's decimals and closes past bars.
    #[test]
    fn parses_rest_fixture() {
        let body = include_bytes!("../fixtures/lighter/candles_5m.json");
        let series = series("lighter:perp:BTC", Timeframe::FiveMinutes);
        let now = 1_795_277_400_000 + 60_000;
        let candles = parse_candles(200, body, &series, BTC, FeedState::Live, now).unwrap();
        assert_eq!(candles.len(), 3);
        assert_eq!(candles[0].start_ms, 1_795_276_800_000);
        assert_eq!(candles[0].open.to_string(), "59922.6");
        assert_eq!(candles[0].close.to_string(), "59863");
        assert_eq!(candles[0].base_volume.to_string(), "31.80397");
        assert_eq!(
            candles[0].quote_turnover.unwrap().to_string(),
            "1905034.828323"
        );
        assert_eq!(candles[1].base_volume.to_string(), "32.82686");
        assert!(candles[1].is_final);
        assert!(!candles[2].is_final);
        assert_eq!(candles[2].source.to_string(), "lighter.rest");
        assert_eq!(candles[2].instrument_id.to_string(), "lighter:perp:BTC");
    }

    /// Parses the daily fixture on midnight UTC bars in ascending order.
    #[test]
    fn parses_daily_fixture() {
        let body = include_bytes!("../fixtures/lighter/candles_1d.json");
        let series = series("lighter:perp:BTC", Timeframe::Day);
        let candles =
            parse_candles(200, body, &series, BTC, FeedState::Live, 1_800_000_000_000).unwrap();
        assert_eq!(candles.len(), 200);
        assert_eq!(candles[0].start_ms, 1_778_025_600_000);
        assert_eq!(candles[0].base_volume.to_string(), "12209.62398");
        assert_eq!(
            candles[0].quote_turnover.unwrap().to_string(),
            "996130450.626878"
        );
        assert!(candles.iter().all(|bar| bar.is_final));
    }

    /// Defaults omitted zero volumes and rounds half to even.
    #[test]
    fn defaults_omitted_volumes() {
        let series = series("lighter:perp:BTC", Timeframe::Minute);
        let body = br#"{"code":200,"r":"1m","c":[{"t":60000,"o":100.05,"h":100.15,"l":100.05,"c":100.05,"i":7}]}"#;
        let candles = parse_candles(200, body, &series, BTC, FeedState::Poll, 0).unwrap();
        assert_eq!(candles[0].base_volume, Decimal::ZERO);
        assert_eq!(candles[0].quote_turnover, Some(Decimal::ZERO));
        assert_eq!(candles[0].open.to_string(), "100");
        assert_eq!(candles[0].high.to_string(), "100.2");
        assert_eq!(candles[0].feed_state, FeedState::Poll);
        let empty = br#"{"code":200,"r":"1m"}"#;
        assert!(
            parse_candles(200, empty, &series, BTC, FeedState::Live, 0)
                .unwrap()
                .is_empty()
        );
    }

    /// Maps throttles and rejects failures and malformed rows.
    #[test]
    fn maps_rest_failures() {
        let series = series("lighter:perp:BTC", Timeframe::Minute);
        let invalid = include_bytes!("../fixtures/lighter/invalid_param.json");
        assert!(matches!(
            parse_candles(400, invalid, &series, BTC, FeedState::Live, 0),
            Err(MarketError::Unavailable)
        ));
        assert!(matches!(
            parse_candles(405, b"", &series, BTC, FeedState::Live, 0),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_candles(200, br#"{"code":429}"#, &series, BTC, FeedState::Live, 0),
            Err(MarketError::RateLimited)
        ));
        for malformed in [
            &br#"{"code":200,"c":[{"t":60001,"o":1,"h":1,"l":1,"c":1}]}"#[..],
            br#"{"code":200,"c":[{"t":60000,"o":"1","h":1,"l":1,"c":1}]}"#,
            br#"{"code":200,"c":[{"t":60000,"o":1,"h":1,"l":1,"c":1,"v":-1}]}"#,
            br#"{"code":200,"c":[{"t":60000,"o":1,"h":1,"l":1,"c":1},{"t":60000,"o":1,"h":1,"l":1,"c":1}]}"#,
            br#"{"code":200,"c":[{"t":60000,"h":1,"l":1,"c":1}]}"#,
            b"<html>",
        ] {
            assert!(matches!(
                parse_candles(200, malformed, &series, BTC, FeedState::Live, 0),
                Err(MarketError::Unavailable)
            ));
        }
    }
}
