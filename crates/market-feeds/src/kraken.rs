// SPDX-License-Identifier: MIT
//! Kraken public spot candles from REST OHLC and the WebSocket v2 `ohlc` channel.
//!
//! Joseph IDs use the pair's REST alternate name, such as `kraken:spot:XBTUSD`.
//! History uses `GET /0/public/OHLC`, which serves only the newest 720 bars of
//! each interval; older windows report gaps. The stream resolves the v2 symbol
//! (`BTC/USD`) from `GET /0/public/AssetPairs`. Kraken weekly bars open on
//! Thursdays, off the shared Monday grid, so `1w` is not offered.
//! [Kraken OHLC](https://docs.kraken.com/api/docs/rest-api/get-ohlc-data)
//! · [Kraken WebSocket v2 OHLC](https://docs.kraken.com/api/docs/websocket-v2/ohlc)

use crate::{
    http::{self, MAX_RESPONSE_BYTES},
    normalize::{
        Ohlcv, Receipt, candle, exact_decimal, number_decimal, rfc3339_ms, seconds_to_ms,
        settled_final,
    },
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use jiff::Timestamp;
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError,
    POLL_SETTLE_MS, Series,
};
use serde::Deserialize;
use serde_json::{Number, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// Bars Kraken retains and returns per interval.
const PAGE: u64 = 720;
/// Longest silence tolerated; Kraken sends a heartbeat every second.
const IDLE: Duration = Duration::from_secs(15);
/// Largest AssetPairs response accepted for one pair.
const MAX_PAIR_BYTES: usize = 64 * 1024;
/// History provenance label.
const REST: Source = Source::new(Venue::Kraken, Transport::Rest);
/// Stream provenance label.
const WS: Source = Source::new(Venue::Kraken, Transport::WebSocket);
/// OHLC intervals that fall on the shared UTC grid.
const TIMEFRAMES: &[Timeframe] = &[
    Timeframe::Minute,
    Timeframe::FiveMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::ThirtyMinutes,
    Timeframe::Hour,
    Timeframe::FourHours,
    Timeframe::Day,
];

/// Public Kraken REST origin and WebSocket v2 URL.
pub struct KrakenEndpoints {
    /// HTTP origin serving `/0/public/*`.
    pub rest: String,
    /// WebSocket v2 public URL.
    pub ws: String,
}

impl Default for KrakenEndpoints {
    /// Uses the public production endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.kraken.com".into(),
            ws: "wss://ws.kraken.com/v2".into(),
        }
    }
}

/// Converts Kraken OHLC rows and v2 `ohlc` updates to Joseph candles.
pub struct Kraken {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: KrakenEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// WebSocket v2 symbols already resolved, keyed by REST alternate name.
    symbols: Mutex<HashMap<String, String>>,
}

/// Returns the REST alternate name of `instrument` after checking that it is
/// a Kraken spot ID of 1–32 uppercase letters, digits or dots. Others return
/// InvalidRequest.
pub(crate) fn pair(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    if instrument.venue() == Venue::Kraken
        && instrument.market_type() == MarketType::Spot
        && id.len() <= 32
        && id
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'.')
    {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest("invalid Kraken pair"))
    }
}

/// Returns the interval in minutes for `timeframe`, if Kraken has one on the grid.
fn minutes(timeframe: Timeframe) -> Option<u64> {
    Some(match timeframe {
        Timeframe::Minute => 1,
        Timeframe::FiveMinutes => 5,
        Timeframe::FifteenMinutes => 15,
        Timeframe::ThirtyMinutes => 30,
        Timeframe::Hour => 60,
        Timeframe::FourHours => 240,
        Timeframe::Day => 1_440,
        _ => return None,
    })
}

/// Returns the interval in minutes for a validated `series`.
fn series_minutes(series: &Series) -> Result<u64, MarketError> {
    minutes(series.timeframe).ok_or(MarketError::InvalidRequest(
        "timeframe is not offered by the venue",
    ))
}

/// Maps Kraken's `errors` list to a market error. Throttles return
/// RateLimited, an unknown pair InvalidRequest, others Unavailable.
pub(crate) fn error(errors: &[String]) -> MarketError {
    if errors.iter().any(|error| {
        error.starts_with("EAPI:Rate limit")
            || error.starts_with("EGeneral:Too many requests")
            || error.starts_with("EService:Throttled")
    }) {
        MarketError::RateLimited
    } else if errors
        .iter()
        .any(|error| error.starts_with("EQuery:Unknown asset pair"))
    {
        MarketError::InvalidRequest("instrument is not listed by the venue")
    } else {
        MarketError::Unavailable
    }
}

/// Converts a v1 `wsname` such as `XBT/USD` to the v2 symbol `BTC/USD`.
fn v2_symbol(wsname: &str) -> Option<String> {
    let (base, quote) = wsname.split_once('/')?;
    let rename = |asset| match asset {
        "XBT" => "BTC",
        "XDG" => "DOGE",
        other => other,
    };
    Some(format!("{}/{}", rename(base), rename(quote)))
}

impl Kraken {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: KrakenEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
            symbols: Mutex::default(),
        })
    }

    /// Fetches the newest bars of `window` that Kraken retains, at most `window.limit`.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        let url = format!(
            "{}/0/public/OHLC",
            self.endpoints.rest.trim_end_matches('/')
        );
        let mut query = vec![
            ("pair", pair(&series.instrument)?.to_owned()),
            ("interval", series_minutes(series)?.to_string()),
        ];
        if let Some(since) = (window.from_ms / 1_000).checked_sub(1) {
            query.push(("since", since.to_string()));
        }
        let reply = http::send(self.http.get(url).query(&query), MAX_RESPONSE_BYTES).await?;
        let mut candles = parse_ohlc(reply.status, &reply.body, series, self.clock.now_ms())?;
        candles
            .retain(|candle| candle.start_ms >= window.from_ms && candle.start_ms < window.to_ms);
        let excess = candles.len().saturating_sub(window.limit as usize);
        candles.drain(..excess);
        Ok(candles)
    }

    /// Returns the v2 symbol of `alt`, resolving it once through AssetPairs.
    async fn symbol(&self, alt: &str) -> Result<String, MarketError> {
        if let Some(symbol) = self
            .symbols
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(alt)
        {
            return Ok(symbol.clone());
        }
        let url = format!(
            "{}/0/public/AssetPairs",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[("pair", alt)]);
        let reply = http::send(request, MAX_PAIR_BYTES).await?;
        let symbol = parse_pair(reply.status, &reply.body, alt)?;
        self.symbols
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(alt.to_owned(), symbol.clone());
        Ok(symbol)
    }

    /// Subscribes to the `ohlc` channel of `series` and closes each bar when
    /// the first update of a later bar arrives.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        let alt = pair(&series.instrument)?;
        let interval = series_minutes(&series)?;
        let symbol = self.symbol(alt).await?;
        let subscribe = serde_json::json!({
            "method": "subscribe",
            "params": {"channel": "ohlc", "symbol": [symbol], "interval": interval},
        })
        .to_string();
        let mut frames = ws::open(ws::Channel {
            url: self.endpoints.ws.clone(),
            subscribe: Some(subscribe),
            keepalive: None,
            idle: IDLE,
        })
        .await?;
        let clock = self.clock.clone();
        Ok(Box::pin(async_stream::try_stream! {
            let mut closer = Closer::default();
            while let Some(frame) = frames.next().await {
                let now = clock.now_ms();
                for candle in closer.apply(parse_frame(&frame?, &series, &symbol, now)?, now) {
                    yield candle;
                }
            }
        }))
    }
}

impl MarketDataPort for Kraken {
    /// Serves Kraken spot pairs at grid-aligned intervals up to one day.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        pair(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: PAGE,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Returns [`POLL_SETTLE_MS`]: the venue's REST candles lag the bar's end.
    fn settle_ms(&self, _instrument: &Instrument) -> u64 {
        POLL_SETTLE_MS
    }

    /// Reports live REST provenance for Kraken history.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, REST)
    }

    /// Returns candle history for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(self.fetch(window))
    }

    /// Opens and returns the `ohlc` channel stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }
}

/// Common REST envelope.
#[derive(Deserialize)]
struct Reply<T> {
    /// Error strings; empty on success.
    error: Vec<String>,
    /// Result payload, absent on failure.
    result: Option<T>,
}

/// Positional OHLC row: start seconds, open, high, low, close, VWAP, base
/// volume and trade count.
#[derive(Deserialize)]
struct Row(u64, String, String, String, String, String, String, u64);

/// Parses an OHLC response with HTTP `status` and `body` for `series` at
/// receipt time `now_ms`. Kraken's error strings map as in `error`;
/// malformed data return Unavailable. Rows come back ascending; the newest is
/// the still-forming bar.
pub(crate) fn parse_ohlc(
    status: u16,
    body: &[u8],
    series: &Series,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let reply: Reply<HashMap<String, Value>> =
        serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    if !reply.error.is_empty() {
        return Err(error(&reply.error));
    }
    let mut result = reply.result.ok_or(MarketError::Unavailable)?;
    result.remove("last");
    if status != 200 || result.len() != 1 {
        return Err(MarketError::Unavailable);
    }
    let rows = result
        .into_values()
        .next()
        .ok_or(MarketError::Unavailable)?;
    let rows: Vec<Row> = serde_json::from_value(rows).map_err(|_| MarketError::Unavailable)?;
    let candles = rows
        .into_iter()
        .map(|Row(time, open, high, low, close, _vwap, volume, count)| {
            let start_ms = seconds_to_ms(time)?;
            let end_ms = series
                .timeframe
                .end_of(start_ms)
                .ok_or(MarketError::Unavailable)?;
            candle(
                series,
                Ohlcv {
                    start_ms,
                    end_ms: None,
                    open: exact_decimal(&open)?,
                    high: exact_decimal(&high)?,
                    low: exact_decimal(&low)?,
                    close: exact_decimal(&close)?,
                    base_volume: exact_decimal(&volume)?,
                    quote_turnover: None,
                    trade_count: Some(count),
                },
                Receipt {
                    source: REST,
                    feed_state: FeedState::Live,
                    received_at_ms: now_ms,
                    event_ts_ms: None,
                    is_final: settled_final(end_ms, now_ms),
                },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    if candles
        .windows(2)
        .any(|pair| pair[0].start_ms >= pair[1].start_ms)
    {
        return Err(MarketError::Unavailable);
    }
    Ok(candles)
}

/// Pair metadata needed to subscribe.
#[derive(Deserialize)]
struct PairInfo {
    /// REST alternate name, such as `XBTUSD`.
    altname: String,
    /// v1 WebSocket name, such as `XBT/USD`.
    wsname: Option<String>,
}

/// Parses an AssetPairs response with HTTP `status` and `body` and returns
/// the v2 symbol of the pair whose alternate name is `alt`.
pub(crate) fn parse_pair(status: u16, body: &[u8], alt: &str) -> Result<String, MarketError> {
    let reply: Reply<HashMap<String, PairInfo>> =
        serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    if !reply.error.is_empty() {
        return Err(error(&reply.error));
    }
    if status != 200 {
        return Err(MarketError::Unavailable);
    }
    reply
        .result
        .ok_or(MarketError::Unavailable)?
        .into_values()
        .find(|info| info.altname == alt)
        .and_then(|info| v2_symbol(info.wsname.as_deref()?))
        .ok_or(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        ))
}

/// WebSocket v2 message: a channel push or a method reply.
#[derive(Deserialize)]
struct Frame {
    /// Channel of a push, such as `ohlc` or `heartbeat`.
    channel: Option<String>,
    /// Push time, RFC 3339.
    timestamp: Option<String>,
    /// Updates of an `ohlc` push.
    data: Option<Vec<Value>>,
    /// Outcome of a method request.
    success: Option<bool>,
    /// Error text of a failed method request.
    error: Option<String>,
}

/// One `ohlc` update; prices and volume are JSON numbers.
#[derive(Deserialize)]
struct PushedBar {
    /// v2 symbol such as `BTC/USD`.
    symbol: String,
    /// Opening price.
    open: Number,
    /// Highest price.
    high: Number,
    /// Lowest price.
    low: Number,
    /// Latest price.
    close: Number,
    /// Count of trades.
    trades: u64,
    /// Base volume.
    volume: Number,
    /// Bar start, RFC 3339.
    interval_begin: String,
    /// Interval in minutes.
    interval: u64,
}

/// Parses a WebSocket text `raw` for `series` and v2 `symbol` at receipt time
/// `now_ms` into forming candles. Heartbeats, status pushes, replies and
/// other symbols return no candles; a rejected request returns RateLimited
/// for a message-rate error and Unavailable otherwise.
pub(crate) fn parse_frame(
    raw: &str,
    series: &Series,
    symbol: &str,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let frame: Frame = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if frame.success == Some(false) {
        let throttled = frame
            .error
            .is_some_and(|error| error.contains("Exceeded msg rate"));
        return Err(if throttled {
            MarketError::RateLimited
        } else {
            MarketError::Unavailable
        });
    }
    if frame.channel.as_deref() != Some("ohlc") {
        return Ok(Vec::new());
    }
    let interval = series_minutes(series)?;
    let event_ts_ms = frame
        .timestamp
        .and_then(|time| time.parse::<Timestamp>().ok())
        .and_then(|time| u64::try_from(time.as_millisecond()).ok());
    let mut candles = Vec::new();
    for value in frame.data.ok_or(MarketError::Unavailable)? {
        let bar: PushedBar = serde_json::from_value(value).map_err(|_| MarketError::Unavailable)?;
        if bar.symbol != symbol {
            continue;
        }
        if bar.interval != interval {
            return Err(MarketError::Unavailable);
        }
        candles.push(candle(
            series,
            Ohlcv {
                start_ms: rfc3339_ms(&bar.interval_begin)?,
                end_ms: None,
                open: number_decimal(&bar.open)?,
                high: number_decimal(&bar.high)?,
                low: number_decimal(&bar.low)?,
                close: number_decimal(&bar.close)?,
                base_volume: number_decimal(&bar.volume)?,
                quote_turnover: None,
                trade_count: Some(bar.trades),
            },
            Receipt {
                source: WS,
                feed_state: FeedState::Live,
                received_at_ms: now_ms,
                event_ts_ms,
                is_final: false,
            },
        )?);
    }
    candles.sort_by_key(|candle| candle.start_ms);
    Ok(candles)
}

/// Infers closure for a stream without a closed-bar flag.
#[derive(Default)]
struct Closer {
    /// Latest bar forwarded, kept until a later bar starts.
    last: Option<Candle>,
}

impl Closer {
    /// Returns `incoming` ascending candles with closure applied at receipt
    /// time `now_ms`. A bar whose end has passed is final. The previous bar
    /// is re-emitted as final when a later bar starts, and updates older than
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

    /// Builds the series `id` at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Accepts alternate names and maps intervals and v2 symbols.
    #[test]
    fn resolves_pairs_and_intervals() {
        assert_eq!(
            pair(&"kraken:spot:XBTUSD".parse().unwrap()).unwrap(),
            "XBTUSD"
        );
        for rejected in [
            "kraken:spot:XBT/USD",
            "kraken:perp:XBTUSD",
            "kraken:spot:xbtusd",
        ] {
            assert!(matches!(
                pair(&rejected.parse().unwrap()),
                Err(MarketError::InvalidRequest(_))
            ));
        }
        assert_eq!(minutes(Timeframe::FourHours), Some(240));
        assert!(minutes(Timeframe::Week).is_none());
        assert_eq!(v2_symbol("XBT/USD").as_deref(), Some("BTC/USD"));
        assert_eq!(v2_symbol("XDG/EUR").as_deref(), Some("DOGE/EUR"));
        let pairs = include_bytes!("../fixtures/kraken/asset_pairs.json");
        assert_eq!(parse_pair(200, pairs, "XBTUSD").unwrap(), "BTC/USD");
        assert!(matches!(
            parse_pair(200, pairs, "ETHUSD"),
            Err(MarketError::InvalidRequest(_))
        ));
    }

    /// Parses OHLC rows with string prices and the forming bar last.
    #[test]
    fn parses_rest_fixture() {
        let series = series("kraken:spot:XBTUSD", Timeframe::Minute);
        let body = include_bytes!("../fixtures/kraken/ohlc_1m.json");
        let candles = parse_ohlc(200, body, &series, 1_700_000_150_000).unwrap();
        assert_eq!(candles.len(), 3);
        assert_eq!(candles[0].start_ms, 1_699_999_980_000);
        assert_eq!(candles[0].close.to_string(), "37011.5");
        assert_eq!(candles[0].base_volume.to_string(), "3.39243896");
        assert_eq!(candles[0].trade_count, Some(23));
        assert!(candles[1].is_final);
        assert!(!candles[2].is_final);
        assert_eq!(candles[2].source.to_string(), "kraken.rest");
    }

    /// Maps throttles and unknown pairs and rejects malformed rows.
    #[test]
    fn maps_rest_failures() {
        let series = series("kraken:spot:XBTUSD", Timeframe::Minute);
        let throttled = include_bytes!("../fixtures/kraken/rate_limited.json");
        assert!(matches!(
            parse_ohlc(200, throttled, &series, 0),
            Err(MarketError::RateLimited)
        ));
        let unknown = br#"{"error":["EQuery:Unknown asset pair"]}"#;
        assert!(matches!(
            parse_ohlc(200, unknown, &series, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        for malformed in [
            &br#"{"error":[],"result":{"XXBTZUSD":[[1700000010,"1","1","1","1","1","1",1]],"last":0}}"#[..],
            br#"{"error":[],"result":{"XXBTZUSD":[[1700000040,"1","1","1","1","1","-1",1]],"last":0}}"#,
            br#"{"error":[],"result":{"XXBTZUSD":[[1700000040,1,1,1,1,1,1,1]],"last":0}}"#,
            br#"{"error":[],"result":{"last":0}}"#,
            br#"{"error":[],"result":{"XXBTZUSD":[[1700000040,"1","1","1","1","1","1",1],[1700000040,"1","1","1","1","1","1",1]],"last":0}}"#,
        ] {
            assert!(matches!(
                parse_ohlc(200, malformed, &series, 0),
                Err(MarketError::Unavailable)
            ));
        }
    }

    /// Parses the snapshot and updates and closes each bar when the next begins.
    #[test]
    fn parses_stream_fixture_and_infers_closure() {
        let fixture: Vec<String> =
            serde_json::from_str(include_str!("../fixtures/kraken/ws_ohlc_1m.json")).unwrap();
        let series = series("kraken:spot:XBTUSD", Timeframe::Minute);
        let mut closer = Closer::default();
        let mut run =
            |raw: &str, now| closer.apply(parse_frame(raw, &series, "BTC/USD", now).unwrap(), now);
        assert!(run(&fixture[0], 1_700_000_050_000).is_empty());
        let snapshot = run(&fixture[1], 1_700_000_050_000);
        assert_eq!(snapshot.len(), 2);
        assert!(snapshot[0].is_final);
        assert!(!snapshot[1].is_final);
        assert_eq!(snapshot[1].close.to_string(), "37016.2");
        assert_eq!(snapshot[1].event_ts_ms, Some(1_700_000_050_000));
        assert!(run(&fixture[2], 1_700_000_055_000).len() == 1);
        let rollover = run(&fixture[3], 1_700_000_100_200);
        assert_eq!(rollover.len(), 2);
        assert_eq!(rollover[0].start_ms, 1_700_000_040_000);
        assert!(rollover[0].is_final);
        assert_eq!(rollover[0].close.to_string(), "37020.1");
        assert_eq!(rollover[1].start_ms, 1_700_000_100_000);
        assert!(!rollover[1].is_final);
        assert_eq!(rollover[1].source.to_string(), "kraken.ws");
        assert!(run(&fixture[4], 1_700_000_100_300).is_empty());
        assert!(matches!(
            parse_frame(
                r#"{"method":"subscribe","success":false,"error":"Exceeded msg rate"}"#,
                &series,
                "BTC/USD",
                0
            ),
            Err(MarketError::RateLimited)
        ));
        assert!(parse_frame("[]", &series, "BTC/USD", 0).is_err());
    }
}
