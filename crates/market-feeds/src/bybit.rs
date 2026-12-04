// SPDX-License-Identifier: AGPL-3.0-only
//! Bybit v5 public spot and USDT linear perpetual candles.
//!
//! Joseph IDs follow the Market service: `bybit:spot:S_BTCUSDT` for spot and
//! `bybit:perp:BTCUSDT` for linear perpetuals. History uses
//! `GET /v5/market/kline`; live bars use the public `kline.{interval}.{symbol}`
//! topic. [Bybit kline](https://bybit-exchange.github.io/docs/v5/market/kline)
//! · [Bybit kline stream](https://bybit-exchange.github.io/docs/v5/websocket/public/kline)

use crate::{
    http::{self, MAX_RESPONSE_BYTES},
    normalize::{
        Ohlcv, Receipt, candle, exact_decimal, integer, page_backward, pushed_final, rest_final,
    },
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError, Series,
};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

/// Largest number of rows one kline request returns.
const PAGE: u64 = 1_000;
/// Prefix that the Market service gives Bybit spot market IDs.
const SPOT_PREFIX: &str = "S_";
/// Application heartbeat recommended by Bybit.
const PING: &str = r#"{"op":"ping"}"#;
/// Period between application heartbeats.
const PING_EVERY: Duration = Duration::from_secs(20);
/// Longest silence tolerated on a quiet kline topic.
const IDLE: Duration = Duration::from_secs(45);
/// History provenance label.
const REST: Source = Source::new(Venue::Bybit, Transport::Rest);
/// Stream provenance label.
const WS: Source = Source::new(Venue::Bybit, Transport::WebSocket);
/// Kline intervals that fall on the shared UTC grid.
const TIMEFRAMES: &[Timeframe] = &[
    Timeframe::Minute,
    Timeframe::ThreeMinutes,
    Timeframe::FiveMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::ThirtyMinutes,
    Timeframe::Hour,
    Timeframe::TwoHours,
    Timeframe::FourHours,
    Timeframe::SixHours,
    Timeframe::TwelveHours,
    Timeframe::Day,
    Timeframe::Week,
    Timeframe::Month,
];

/// Public Bybit REST origin and WebSocket channels.
pub struct BybitEndpoints {
    /// HTTP origin serving `/v5/market/kline`.
    pub rest: String,
    /// Public spot WebSocket URL.
    pub spot_ws: String,
    /// Public USDT and USDC linear contract WebSocket URL.
    pub linear_ws: String,
}

impl Default for BybitEndpoints {
    /// Uses the public mainnet endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.bybit.com".into(),
            spot_ws: "wss://stream.bybit.com/v5/public/spot".into(),
            linear_ws: "wss://stream.bybit.com/v5/public/linear".into(),
        }
    }
}

/// Converts Bybit REST klines and kline topic updates to Joseph candles.
pub struct Bybit {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: BybitEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

/// Bybit product category and native symbol of a routed instrument.
pub(crate) struct Market<'a> {
    /// True for `category=spot`, false for `category=linear`.
    pub(crate) spot: bool,
    /// Native symbol without the Joseph spot prefix.
    pub(crate) symbol: &'a str,
}

impl Market<'_> {
    /// Returns the v5 category parameter.
    pub(crate) const fn category(&self) -> &'static str {
        if self.spot { "spot" } else { "linear" }
    }
}

/// Resolves `instrument` to a Bybit category and symbol. Returns
/// InvalidRequest for other venues, market types or symbol syntax.
pub(crate) fn market(instrument: &Instrument) -> Result<Market<'_>, MarketError> {
    let invalid = MarketError::InvalidRequest("invalid Bybit market ID");
    if instrument.venue() != Venue::Bybit {
        return Err(invalid);
    }
    let (spot, symbol) = match instrument.market_type() {
        MarketType::Spot => (
            true,
            instrument
                .venue_market_id()
                .strip_prefix(SPOT_PREFIX)
                .ok_or(invalid.clone())?,
        ),
        MarketType::Perp => (false, instrument.venue_market_id()),
        _ => return Err(invalid),
    };
    if symbol.is_empty()
        || symbol.len() > 32
        || !symbol
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return Err(invalid);
    }
    Ok(Market { spot, symbol })
}

/// Returns Bybit's interval token for `timeframe`, if it has one.
fn interval(timeframe: Timeframe) -> Option<&'static str> {
    Some(match timeframe {
        Timeframe::Minute => "1",
        Timeframe::ThreeMinutes => "3",
        Timeframe::FiveMinutes => "5",
        Timeframe::FifteenMinutes => "15",
        Timeframe::ThirtyMinutes => "30",
        Timeframe::Hour => "60",
        Timeframe::TwoHours => "120",
        Timeframe::FourHours => "240",
        Timeframe::SixHours => "360",
        Timeframe::TwelveHours => "720",
        Timeframe::Day => "D",
        Timeframe::Week => "W",
        Timeframe::Month => "M",
        Timeframe::EightHours => return None,
    })
}

/// Returns the interval token for a validated `series`.
fn series_interval(series: &Series) -> Result<&'static str, MarketError> {
    interval(series.timeframe).ok_or(MarketError::InvalidRequest(
        "timeframe is not offered by the venue",
    ))
}

impl Bybit {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: BybitEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
        })
    }

    /// Requests up to `bars` klines of `series` opening in `[start, end)`.
    async fn page(
        &self,
        series: &Series,
        start: u64,
        end: u64,
        bars: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let market = market(&series.instrument)?;
        let url = format!(
            "{}/v5/market/kline",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[
            ("category", market.category().to_owned()),
            ("symbol", market.symbol.to_owned()),
            ("interval", series_interval(series)?.to_owned()),
            ("start", start.to_string()),
            ("end", (end - 1).to_string()),
            ("limit", bars.to_string()),
        ]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        parse_klines(reply.status, &reply.body, series, self.clock.now_ms())
    }

    /// Pages `window` backwards in requests of at most 1,000 klines.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        page_backward(&window, PAGE, |start, end, bars| {
            self.page(series, start, end, bars)
        })
        .await
    }

    /// Subscribes to the kline topic of `series` on its category's channel.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        let market = market(&series.instrument)?;
        let topic = format!("kline.{}.{}", series_interval(&series)?, market.symbol);
        let url = if market.spot {
            &self.endpoints.spot_ws
        } else {
            &self.endpoints.linear_ws
        };
        let subscribe = serde_json::json!({"op": "subscribe", "args": [topic]}).to_string();
        let mut frames = ws::open(ws::Channel {
            url: url.clone(),
            subscribe: Some(subscribe),
            keepalive: Some((PING, PING_EVERY)),
            idle: IDLE,
        })
        .await?;
        let clock = self.clock.clone();
        Ok(Box::pin(async_stream::try_stream! {
            while let Some(frame) = frames.next().await {
                for candle in parse_frame(&frame?, &series, &topic, clock.now_ms())? {
                    yield candle;
                }
            }
        }))
    }
}

impl MarketDataPort for Bybit {
    /// Serves spot and linear perpetual IDs at Bybit's grid-aligned intervals.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        market(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: PAGE,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Reports live REST provenance for Bybit history.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, REST)
    }

    /// Returns candle history for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(self.fetch(window))
    }

    /// Opens and returns the kline topic stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }
}

/// Common v5 response envelope.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    /// Zero on success, otherwise a Bybit error code.
    ret_code: i64,
    /// Result payload, an empty object on failure.
    result: Option<serde_json::Value>,
}

/// Kline result payload.
#[derive(Deserialize)]
struct KlineList {
    /// Rows sorted newest first.
    list: Vec<KlineRow>,
}

/// Positional kline: start ms, open, high, low, close, base volume, quote turnover.
#[derive(Deserialize)]
struct KlineRow(String, String, String, String, String, String, String);

/// Parses a kline response with HTTP `status` and `body` for `series` at
/// receipt time `now_ms`. HTTP 403 and codes 10006 and 10018 are Bybit's
/// throttles and return RateLimited; code 10001 rejects the symbol and returns
/// InvalidRequest. Malformed data return Unavailable. Rows come back ascending.
pub(crate) fn parse_klines(
    status: u16,
    body: &[u8],
    series: &Series,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    if status == 403 {
        return Err(MarketError::RateLimited);
    }
    let reply: Reply = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    match reply.ret_code {
        0 if status == 200 => {}
        10006 | 10018 => return Err(MarketError::RateLimited),
        10001 => {
            return Err(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ));
        }
        _ => return Err(MarketError::Unavailable),
    }
    let result = reply.result.ok_or(MarketError::Unavailable)?;
    let rows = serde_json::from_value::<KlineList>(result)
        .map_err(|_| MarketError::Unavailable)?
        .list;
    rows.into_iter()
        .rev()
        .map(
            |KlineRow(start, open, high, low, close, volume, turnover)| {
                let start_ms = integer(&start)?;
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
                        quote_turnover: Some(exact_decimal(&turnover)?),
                        trade_count: None,
                    },
                    Receipt {
                        source: REST,
                        feed_state: FeedState::Live,
                        received_at_ms: now_ms,
                        event_ts_ms: None,
                        is_final: rest_final(end_ms, now_ms),
                    },
                )
            },
        )
        .collect()
}

/// WebSocket message: a topic push, a subscription reply or a pong.
#[derive(Deserialize)]
struct Frame {
    /// Topic of a data push.
    topic: Option<String>,
    /// Kline updates of a data push.
    data: Option<Vec<PushedKline>>,
    /// Outcome of a subscribe or ping request.
    success: Option<bool>,
}

/// One pushed kline.
#[derive(Deserialize)]
struct PushedKline {
    /// Inclusive start in UTC milliseconds.
    start: u64,
    /// Inclusive end in UTC milliseconds.
    end: u64,
    /// Native interval token.
    interval: String,
    /// Opening price.
    open: String,
    /// Latest or closing price.
    close: String,
    /// Highest price.
    high: String,
    /// Lowest price.
    low: String,
    /// Base volume.
    volume: String,
    /// Quote turnover.
    turnover: String,
    /// Bybit's closed-bar flag.
    confirm: bool,
    /// Venue event time in UTC milliseconds.
    timestamp: u64,
}

/// Parses a WebSocket text `raw` for `series` on `topic` at receipt time
/// `now_ms`. Replies, pongs and other topics return no candles; a rejected
/// subscription or malformed push returns Unavailable.
pub(crate) fn parse_frame(
    raw: &str,
    series: &Series,
    topic: &str,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let frame: Frame = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if frame.success == Some(false) {
        return Err(MarketError::Unavailable);
    }
    if frame.topic.as_deref() != Some(topic) {
        return Ok(Vec::new());
    }
    let token = series_interval(series)?;
    frame
        .data
        .ok_or(MarketError::Unavailable)?
        .into_iter()
        .map(|bar| {
            if bar.interval != token {
                return Err(MarketError::Unavailable);
            }
            let end_ms = bar.end.checked_add(1).ok_or(MarketError::Unavailable)?;
            candle(
                series,
                Ohlcv {
                    start_ms: bar.start,
                    end_ms: Some(end_ms),
                    open: exact_decimal(&bar.open)?,
                    high: exact_decimal(&bar.high)?,
                    low: exact_decimal(&bar.low)?,
                    close: exact_decimal(&bar.close)?,
                    base_volume: exact_decimal(&bar.volume)?,
                    quote_turnover: Some(exact_decimal(&bar.turnover)?),
                    trade_count: None,
                },
                Receipt {
                    source: WS,
                    feed_state: FeedState::Live,
                    received_at_ms: now_ms,
                    event_ts_ms: Some(bar.timestamp),
                    is_final: pushed_final(bar.confirm, end_ms, now_ms),
                },
            )
        })
        .collect()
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

    /// Accepts the Market service's Bybit IDs and rejects inverse, futures and unprefixed spot IDs.
    #[test]
    fn resolves_categories_and_symbols() {
        let spot: Instrument = "bybit:spot:S_BTCUSDT".parse().unwrap();
        let resolved = market(&spot).unwrap();
        assert_eq!((resolved.category(), resolved.symbol), ("spot", "BTCUSDT"));
        let perp: Instrument = "bybit:perp:BTCUSDT".parse().unwrap();
        assert_eq!(market(&perp).unwrap().category(), "linear");
        for rejected in [
            "bybit:spot:BTCUSDT",
            "bybit:perp:I_BTCUSD",
            "bybit:future:BTCUSDT-27DEC24",
            "bybit:perp:btcusdt",
            "okx:perp:BTCUSDT",
        ] {
            let instrument: Instrument = rejected.parse().unwrap();
            assert!(matches!(
                market(&instrument),
                Err(MarketError::InvalidRequest(_))
            ));
        }
        assert_eq!(interval(Timeframe::Day), Some("D"));
        assert!(interval(Timeframe::EightHours).is_none());
    }

    /// Parses the documented kline response newest-first into ascending candles.
    #[test]
    fn parses_rest_fixture() {
        let body = include_bytes!("../fixtures/bybit/kline_linear_1m.json");
        let series = series("bybit:perp:BTCUSDT", Timeframe::Minute);
        let candles = parse_klines(200, body, &series, 1_700_000_150_000).unwrap();
        assert_eq!(candles.len(), 3);
        assert_eq!(candles[0].start_ms, 1_699_999_980_000);
        assert_eq!(candles[2].start_ms, 1_700_000_100_000);
        assert_eq!(candles[0].close.to_string(), "37011.5");
        assert_eq!(candles[0].quote_turnover.unwrap().to_string(), "4589324.11");
        assert!(candles[1].is_final);
        assert!(!candles[2].is_final);
        assert_eq!(candles[2].source.to_string(), "bybit.rest");
        assert_eq!(candles[2].instrument_id.to_string(), "bybit:perp:BTCUSDT");
    }

    /// Maps throttles and symbol rejections and rejects malformed rows.
    #[test]
    fn maps_rest_failures() {
        let series = series("bybit:spot:S_BTCUSDT", Timeframe::Minute);
        let throttled = include_bytes!("../fixtures/bybit/rate_limited.json");
        assert!(matches!(
            parse_klines(200, throttled, &series, 0),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_klines(403, b"", &series, 0),
            Err(MarketError::RateLimited)
        ));
        let unknown = br#"{"retCode":10001,"retMsg":"Not supported symbols","result":{}}"#;
        assert!(matches!(
            parse_klines(200, unknown, &series, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        for malformed in [
            &br#"{"retCode":0,"result":{"list":[["1700000010000","1","1","1","1","1","1"]]}}"#[..],
            br#"{"retCode":0,"result":{"list":[["1700000000000","1.0e3","1","1","1","1","1"]]}}"#,
            br#"{"retCode":0,"result":{"list":[["1700000000000","1","1","1","1","-1","1"]]}}"#,
            br#"{"retCode":0,"result":{"list":[["1700000000000","1","1","1","1"]]}}"#,
            b"<html>",
        ] {
            assert!(matches!(
                parse_klines(200, malformed, &series, 0),
                Err(MarketError::Unavailable)
            ));
        }
    }

    /// Parses forming and confirmed pushes and ignores control replies.
    #[test]
    fn parses_stream_fixture() {
        let fixture: Vec<String> =
            serde_json::from_str(include_str!("../fixtures/bybit/ws_kline_1m.json")).unwrap();
        let series = series("bybit:perp:BTCUSDT", Timeframe::Minute);
        let topic = "kline.1.BTCUSDT";
        let now = 1_700_000_100_100;
        assert!(
            parse_frame(&fixture[0], &series, topic, now)
                .unwrap()
                .is_empty()
        );
        let forming = parse_frame(&fixture[1], &series, topic, now).unwrap();
        assert_eq!(forming.len(), 1);
        assert!(!forming[0].is_final);
        assert_eq!(forming[0].event_ts_ms, Some(1_700_000_070_500));
        assert_eq!(forming[0].source.to_string(), "bybit.ws");
        let closed = parse_frame(&fixture[2], &series, topic, now).unwrap();
        assert!(closed[0].is_final);
        assert_eq!(closed[0].end_ms, 1_700_000_100_000);
        assert!(
            parse_frame(&fixture[3], &series, topic, now)
                .unwrap()
                .is_empty()
        );
        let early = parse_frame(&fixture[2], &series, topic, 1_700_000_090_000).unwrap();
        assert!(!early[0].is_final);
        assert!(matches!(
            parse_frame(
                r#"{"success":false,"ret_msg":"error:handler not found","op":"subscribe"}"#,
                &series,
                topic,
                now
            ),
            Err(MarketError::Unavailable)
        ));
        assert!(parse_frame("not json", &series, topic, now).is_err());
    }
}
