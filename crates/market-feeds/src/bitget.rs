// SPDX-License-Identifier: MIT
//! Bitget v2 public spot and USDT-M perpetual candles.
//!
//! Joseph IDs use Bitget's native symbol: `bitget:perp:BTCUSDT` for the
//! `USDT-FUTURES` product line, as in the Market service, and
//! `bitget:spot:BTCUSDT` for spot. Recent history uses
//! `GET /api/v2/{mix,spot}/market/candles`; older bars come from
//! `history-candles`. Live bars use the public `candle{granularity}` channel,
//! which flags no closed bar, so a bar closes when a later bar starts or its
//! end passes. Daily and longer bars use Bitget's UTC-aligned `utc`
//! granularities. [Bitget API](https://www.bitget.com/api-doc/common/intro)

use crate::{
    http::{self, MAX_RESPONSE_BYTES},
    normalize::{Ohlcv, Receipt, candle, exact_decimal, integer, page_backward, rest_final},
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
use serde_json::Value;
use std::{sync::Arc, time::Duration};

/// Largest `limit` of a `candles` request.
const PAGE: u64 = 1_000;
/// Bars per `history-candles` request; Bitget returns at most 200 and one
/// slot is kept for a bar opening at the exclusive end.
const HISTORY_PAGE: u64 = 199;
/// One day in milliseconds.
const DAY_MS: u64 = 86_400_000;
/// Futures `candles` reach and longest `startTime`–`endTime` span: 90 days,
/// a minute short to stay inside the venue's bound.
const PERP_RECENT_MS: u64 = 90 * DAY_MS - 60_000;
/// Spot `candles` reach and span, kept within the shortest per-granularity
/// lookback Bitget documents for spot candles.
const SPOT_RECENT_MS: u64 = 30 * DAY_MS - 60_000;
/// Success code of the v2 envelope.
pub(crate) const OK: &str = "00000";
/// Envelope codes that mean the client exceeded a request rate.
pub(crate) const THROTTLE_CODES: &[&str] = &["429", "30006", "30007"];
/// Envelope code for a parameter value, such as a symbol, that does not exist.
pub(crate) const UNKNOWN_PARAMETER: &str = "40034";
/// Application heartbeat that Bitget expects at least every 30 seconds.
const PING: &str = "ping";
/// Reply to the application heartbeat.
const PONG: &str = "pong";
/// Period between application heartbeats.
const PING_EVERY: Duration = Duration::from_secs(25);
/// Longest silence tolerated; pongs arrive every heartbeat period.
const IDLE: Duration = Duration::from_secs(45);
/// History provenance label.
const REST: Source = Source::new(Venue::Bitget, Transport::Rest);
/// Stream provenance label.
const WS: Source = Source::new(Venue::Bitget, Transport::WebSocket);
/// USDT-M perpetual granularities on the shared UTC grid.
const PERP_TIMEFRAMES: &[Timeframe] = &[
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
/// Spot granularities offered by both the REST and WebSocket interfaces.
const SPOT_TIMEFRAMES: &[Timeframe] = &[
    Timeframe::Minute,
    Timeframe::FiveMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::ThirtyMinutes,
    Timeframe::Hour,
    Timeframe::FourHours,
    Timeframe::SixHours,
    Timeframe::TwelveHours,
    Timeframe::Day,
    Timeframe::Week,
    Timeframe::Month,
];

/// Public Bitget REST origin and WebSocket channel.
pub struct BitgetEndpoints {
    /// HTTP origin serving `/api/v2/{mix,spot}/market/*`.
    pub rest: String,
    /// Public v2 WebSocket URL serving spot and futures channels.
    pub ws: String,
}

impl Default for BitgetEndpoints {
    /// Uses the public mainnet endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.bitget.com".into(),
            ws: "wss://ws.bitget.com/v2/ws/public".into(),
        }
    }
}

/// Converts Bitget REST candles and candle channel updates to Joseph candles.
pub struct Bitget {
    /// Shared bounded HTTP client.
    pub(crate) http: reqwest::Client,
    /// Configured venue endpoints.
    pub(crate) endpoints: BitgetEndpoints,
    /// UTC receipt clock.
    pub(crate) clock: Arc<dyn Clock>,
}

/// Bitget product line and native symbol of a routed instrument.
#[derive(Clone, Copy)]
pub(crate) struct Market<'a> {
    /// True for spot, false for the `USDT-FUTURES` product line.
    pub(crate) spot: bool,
    /// Native symbol such as `BTCUSDT`.
    pub(crate) symbol: &'a str,
}

impl Market<'_> {
    /// Returns the REST path prefix of the product line.
    const fn prefix(self) -> &'static str {
        if self.spot {
            "/api/v2/spot/market"
        } else {
            "/api/v2/mix/market"
        }
    }

    /// Returns the WebSocket `instType` of the product line.
    const fn inst_type(self) -> &'static str {
        if self.spot { "SPOT" } else { "USDT-FUTURES" }
    }

    /// Returns how far back, and over what span, `candles` answers.
    const fn recent_ms(self) -> u64 {
        if self.spot {
            SPOT_RECENT_MS
        } else {
            PERP_RECENT_MS
        }
    }

    /// Returns the index of the quote-currency volume in a REST row: spot
    /// rows put USDT volume before it, futures rows end with it.
    const fn rest_quote_index(self) -> usize {
        if self.spot { 7 } else { 6 }
    }

    /// Returns the timeframes the product line serves.
    const fn timeframes(self) -> &'static [Timeframe] {
        if self.spot {
            SPOT_TIMEFRAMES
        } else {
            PERP_TIMEFRAMES
        }
    }
}

/// Resolves `instrument` to a Bitget product line and symbol. Returns
/// InvalidRequest for other venues, market types or symbol syntax.
pub(crate) fn market(instrument: &Instrument) -> Result<Market<'_>, MarketError> {
    let invalid = MarketError::InvalidRequest("invalid Bitget market ID");
    if instrument.venue() != Venue::Bitget {
        return Err(invalid);
    }
    let spot = match instrument.market_type() {
        MarketType::Spot => true,
        MarketType::Perp => false,
        _ => return Err(invalid),
    };
    let symbol = instrument.venue_market_id();
    if symbol.len() > 32
        || !symbol
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return Err(invalid);
    }
    Ok(Market { spot, symbol })
}

/// Native REST granularity and WebSocket channel suffix of one timeframe.
#[derive(Debug, Eq, PartialEq)]
struct Interval {
    /// REST `granularity` value.
    rest: &'static str,
    /// Suffix of the `candle{suffix}` channel.
    ws: &'static str,
}

/// Returns the granularity tokens of `timeframe` for the spot or futures
/// line selected by `spot`, if the line offers it.
fn interval(spot: bool, timeframe: Timeframe) -> Option<Interval> {
    let (rest, ws) = match (spot, timeframe) {
        (false, Timeframe::Minute) => ("1m", "1m"),
        (false, Timeframe::ThreeMinutes) => ("3m", "3m"),
        (false, Timeframe::FiveMinutes) => ("5m", "5m"),
        (false, Timeframe::FifteenMinutes) => ("15m", "15m"),
        (false, Timeframe::ThirtyMinutes) => ("30m", "30m"),
        (false, Timeframe::Hour) => ("1H", "1H"),
        (false, Timeframe::TwoHours) => ("2H", "2H"),
        (false, Timeframe::FourHours) => ("4H", "4H"),
        (true, Timeframe::Minute) => ("1min", "1m"),
        (true, Timeframe::FiveMinutes) => ("5min", "5m"),
        (true, Timeframe::FifteenMinutes) => ("15min", "15m"),
        (true, Timeframe::ThirtyMinutes) => ("30min", "30m"),
        (true, Timeframe::Hour) => ("1h", "1H"),
        (true, Timeframe::FourHours) => ("4h", "4H"),
        (_, Timeframe::SixHours) => ("6Hutc", "6Hutc"),
        (_, Timeframe::TwelveHours) => ("12Hutc", "12Hutc"),
        (_, Timeframe::Day) => ("1Dutc", "1Dutc"),
        (_, Timeframe::Week) => ("1Wutc", "1Wutc"),
        (_, Timeframe::Month) => ("1Mutc", "1Mutc"),
        _ => return None,
    };
    Some(Interval { rest, ws })
}

/// Returns the granularity tokens of a validated `series` on `market`.
fn series_interval(market: Market<'_>, series: &Series) -> Result<Interval, MarketError> {
    interval(market.spot, series.timeframe).ok_or(MarketError::InvalidRequest(
        "timeframe is not offered by the venue",
    ))
}

impl Bitget {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: BitgetEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
        })
    }

    /// Sends a GET to `endpoint` of the product line of `series` with
    /// `params` and parses its candles.
    async fn get(
        &self,
        series: &Series,
        endpoint: &str,
        params: Vec<(&'static str, String)>,
    ) -> Result<Vec<Candle>, MarketError> {
        let market = market(&series.instrument)?;
        let interval = series_interval(market, series)?;
        let url = format!(
            "{}{}/{endpoint}",
            self.endpoints.rest.trim_end_matches('/'),
            market.prefix()
        );
        let mut query = vec![
            ("symbol", market.symbol.to_owned()),
            ("granularity", interval.rest.to_owned()),
        ];
        if !market.spot {
            query.push(("productType", "USDT-FUTURES".to_owned()));
        }
        query.extend(params);
        let reply = http::send(self.http.get(url).query(&query), MAX_RESPONSE_BYTES).await?;
        parse_candles(
            reply.status,
            &reply.body,
            series,
            market.rest_quote_index(),
            self.clock.now_ms(),
        )
    }

    /// Requests `candles` of `series` opening in `[start, end)`, a span the
    /// endpoint accepts.
    async fn recent(
        &self,
        series: &Series,
        start: u64,
        end: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let rows = self
            .get(
                series,
                "candles",
                vec![
                    ("startTime", start.to_string()),
                    ("endTime", (end - 1).to_string()),
                    ("limit", PAGE.to_string()),
                ],
            )
            .await?;
        Ok(within(rows, start, end))
    }

    /// Requests up to `bars` finished `history-candles` of `series` opening
    /// in `[start, end)`.
    async fn older(
        &self,
        series: &Series,
        start: u64,
        end: u64,
        bars: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let end_time = series.timeframe.ceil(end).ok_or(MarketError::Unavailable)?;
        let rows = self
            .get(
                series,
                "history-candles",
                vec![
                    ("endTime", end_time.to_string()),
                    ("limit", (bars + 1).to_string()),
                ],
            )
            .await?;
        Ok(within(rows, start, end))
    }

    /// Returns `series` bars opening in `[start, end)`: older than the
    /// `candles` reach from `history-candles` pages, newer ones from
    /// `candles` windows no longer than that reach.
    async fn page(
        &self,
        series: &Series,
        start: u64,
        end: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let reach = market(&series.instrument)?.recent_ms();
        let timeframe = series.timeframe;
        let cutoff = timeframe
            .ceil(self.clock.now_ms().saturating_sub(reach))
            .ok_or(MarketError::Unavailable)?
            .max(start)
            .min(end);
        let mut rows = Vec::new();
        if start < cutoff {
            let old = HistoryWindow {
                series: series.clone(),
                from_ms: start,
                to_ms: cutoff,
                limit: timeframe
                    .count(start, cutoff)
                    .ok_or(MarketError::Unavailable)?,
            };
            rows = page_backward(&old, HISTORY_PAGE, |from, to, bars| {
                self.older(series, from, to, bars)
            })
            .await?;
        }
        let mut cursor = cutoff;
        while cursor < end {
            let window_end = end.min(cursor.saturating_add(reach));
            rows.extend(self.recent(series, cursor, window_end).await?);
            cursor = window_end;
        }
        Ok(rows)
    }

    /// Pages `window` backwards in pages of at most 1,000 bars.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        page_backward(&window, PAGE, |start, end, _bars| {
            self.page(series, start, end)
        })
        .await
    }

    /// Subscribes to the candle channel of `series` and closes each bar when
    /// a later bar starts or its end passes.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        let market = market(&series.instrument)?;
        let channel = format!("candle{}", series_interval(market, &series)?.ws);
        let arg = Arg {
            inst_type: market.inst_type().to_owned(),
            channel,
            inst_id: market.symbol.to_owned(),
        };
        let subscribe = serde_json::json!({
            "op": "subscribe",
            "args": [{"instType": arg.inst_type, "channel": arg.channel, "instId": arg.inst_id}],
        })
        .to_string();
        let mut frames = ws::open(ws::Channel {
            url: self.endpoints.ws.clone(),
            subscribe: Some(subscribe),
            keepalive: Some((PING, PING_EVERY)),
            idle: IDLE,
        })
        .await?;
        let clock = self.clock.clone();
        Ok(Box::pin(async_stream::try_stream! {
            let mut closer = Closer::default();
            while let Some(frame) = frames.next().await {
                let now = clock.now_ms();
                for candle in closer.apply(parse_frame(&frame?, &series, &arg, now)?, now) {
                    yield candle;
                }
            }
        }))
    }
}

impl MarketDataPort for Bitget {
    /// Serves spot and USDT-M perpetual symbols at Bitget's UTC-aligned
    /// granularities.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        let market = market(instrument)?;
        Ok(Capabilities {
            timeframes: market.timeframes(),
            history_page: PAGE,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Reports live REST provenance for Bitget history.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, REST)
    }

    /// Returns candle history for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(self.fetch(window))
    }

    /// Opens and returns the candle channel stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }
}

/// Returns ascending `rows` opening in `[start, end)`, one per start.
fn within(mut rows: Vec<Candle>, start: u64, end: u64) -> Vec<Candle> {
    rows.retain(|row| (start..end).contains(&row.start_ms));
    rows.dedup_by_key(|row| row.start_ms);
    rows
}

/// Returns the text of an envelope `code`, which Bitget sends as a string
/// over REST and as a number over WebSocket.
pub(crate) fn code_text(code: &Value) -> String {
    code.as_str()
        .map_or_else(|| code.to_string(), ToOwned::to_owned)
}

/// Common v2 REST envelope.
#[derive(Deserialize)]
struct Reply {
    /// `00000` on success, otherwise a Bitget error code.
    code: Value,
    /// Candle rows on success, null on failure.
    data: Option<Vec<Vec<String>>>,
}

/// Converts a positional candle `row` of `series` to a candle, reading the
/// quote volume at `quote_index`, with `receipt` metadata.
fn row_candle(
    row: &[String],
    series: &Series,
    quote_index: usize,
    receipt: Receipt,
) -> Result<Candle, MarketError> {
    let [start, open, high, low, close, volume, ..] = row else {
        return Err(MarketError::Unavailable);
    };
    let quote = row.get(quote_index).ok_or(MarketError::Unavailable)?;
    candle(
        series,
        Ohlcv {
            start_ms: integer(start)?,
            end_ms: None,
            open: exact_decimal(open)?,
            high: exact_decimal(high)?,
            low: exact_decimal(low)?,
            close: exact_decimal(close)?,
            base_volume: exact_decimal(volume)?,
            quote_turnover: Some(exact_decimal(quote)?),
            trade_count: None,
        },
        receipt,
    )
}

/// Parses a candle response with HTTP `status` and `body` for `series` at
/// receipt time `now_ms`, reading quote volume at `quote_index`. Throttle
/// codes return RateLimited, an unknown symbol (code 40034) returns
/// InvalidRequest and malformed data return Unavailable. Rows come back
/// ascending.
fn parse_candles(
    status: u16,
    body: &[u8],
    series: &Series,
    quote_index: usize,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let reply: Reply = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let code = code_text(&reply.code);
    if THROTTLE_CODES.contains(&code.as_str()) {
        return Err(MarketError::RateLimited);
    }
    if code == UNKNOWN_PARAMETER {
        return Err(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        ));
    }
    if code != OK || status != 200 {
        return Err(MarketError::Unavailable);
    }
    let mut candles = reply
        .data
        .ok_or(MarketError::Unavailable)?
        .iter()
        .map(|row| {
            let start_ms = integer(row.first().ok_or(MarketError::Unavailable)?)?;
            let end_ms = series
                .timeframe
                .end_of(start_ms)
                .ok_or(MarketError::Unavailable)?;
            row_candle(
                row,
                series,
                quote_index,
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
    Ok(candles)
}

/// Channel identity of a subscription or push.
#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Arg {
    /// `SPOT` or `USDT-FUTURES`.
    inst_type: String,
    /// Channel such as `candle1m`.
    channel: String,
    /// Native symbol.
    inst_id: String,
}

/// WebSocket message: a channel push, a subscription reply or an error.
#[derive(Deserialize)]
struct Frame {
    /// `subscribe` or `error` for replies.
    event: Option<String>,
    /// Error code of an `error` event.
    code: Option<Value>,
    /// Channel of a push or reply.
    arg: Option<Arg>,
    /// `snapshot` on subscribe, then `update`.
    action: Option<String>,
    /// Positional candle rows of a push.
    data: Option<Vec<Vec<String>>>,
    /// Venue push time in UTC milliseconds.
    ts: Option<u64>,
}

/// Parses a WebSocket text `raw` for `series` on channel `arg` at receipt
/// time `now_ms` into forming candles. Pongs, replies and other channels
/// return no candles; a snapshot keeps only its newest bar. An error event
/// returns RateLimited for codes 30006 and 30007 and Unavailable otherwise.
fn parse_frame(
    raw: &str,
    series: &Series,
    arg: &Arg,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    if raw == PONG {
        return Ok(Vec::new());
    }
    let frame: Frame = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if frame.event.as_deref() == Some("error") {
        let code = frame.code.as_ref().map(code_text).unwrap_or_default();
        return Err(if matches!(code.as_str(), "30006" | "30007") {
            MarketError::RateLimited
        } else {
            MarketError::Unavailable
        });
    }
    if frame.arg.as_ref() != Some(arg) {
        return Ok(Vec::new());
    }
    let Some(rows) = frame.data else {
        return Ok(Vec::new());
    };
    let mut candles = rows
        .iter()
        .map(|row| {
            row_candle(
                row,
                series,
                6,
                Receipt {
                    source: WS,
                    feed_state: FeedState::Live,
                    received_at_ms: now_ms,
                    event_ts_ms: frame.ts,
                    is_final: false,
                },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    candles.sort_by_key(|candle| candle.start_ms);
    if frame.action.as_deref() == Some("snapshot") {
        candles = candles.split_off(candles.len().saturating_sub(1));
    }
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

    /// Builds the channel identity of `inst_type`, `channel` and `inst_id`.
    fn arg(inst_type: &str, channel: &str, inst_id: &str) -> Arg {
        Arg {
            inst_type: inst_type.into(),
            channel: channel.into(),
            inst_id: inst_id.into(),
        }
    }

    /// Accepts the Market service's perpetual IDs and plain spot symbols.
    #[test]
    fn resolves_product_lines_and_intervals() {
        let perp: Instrument = "bitget:perp:BTCUSDT".parse().unwrap();
        let resolved = market(&perp).unwrap();
        assert_eq!(
            (resolved.spot, resolved.symbol, resolved.inst_type()),
            (false, "BTCUSDT", "USDT-FUTURES")
        );
        let spot: Instrument = "bitget:spot:ETHBTC".parse().unwrap();
        assert_eq!(market(&spot).unwrap().prefix(), "/api/v2/spot/market");
        for rejected in [
            "bitget:perp:btcusdt",
            "bitget:perp:BTC-USDT",
            "bitget:future:BTCUSDT",
            "bybit:perp:BTCUSDT",
        ] {
            let instrument: Instrument = rejected.parse().unwrap();
            assert!(matches!(
                market(&instrument),
                Err(MarketError::InvalidRequest(_))
            ));
        }
        assert_eq!(
            interval(false, Timeframe::Month),
            Some(Interval {
                rest: "1Mutc",
                ws: "1Mutc"
            })
        );
        assert_eq!(interval(true, Timeframe::Hour).unwrap().rest, "1h");
        assert_eq!(interval(true, Timeframe::Hour).unwrap().ws, "1H");
        assert!(interval(true, Timeframe::TwoHours).is_none());
        assert!(interval(false, Timeframe::EightHours).is_none());
        for spot in [false, true] {
            let line = Market {
                spot,
                symbol: "BTCUSDT",
            };
            for timeframe in Timeframe::KLINES {
                assert_eq!(
                    line.timeframes().contains(&timeframe),
                    interval(spot, timeframe).is_some()
                );
            }
        }
    }

    /// Parses the captured futures candles and marks the newest bar forming.
    #[test]
    fn parses_captured_futures_candles() {
        let body = include_bytes!("../fixtures/bitget/candles_5m.json");
        let five = series("bitget:perp:BTCUSDT", Timeframe::FiveMinutes);
        let candles = parse_candles(200, body, &five, 6, 1_795_277_530_875).unwrap();
        assert_eq!(candles.len(), 3);
        assert_eq!(candles[0].start_ms, 1_795_276_800_000);
        assert_eq!(candles[0].close.to_string(), "59847.9");
        assert_eq!(candles[0].base_volume.to_string(), "59.8029");
        assert_eq!(
            candles[0].quote_turnover.unwrap().to_string(),
            "3581094.23054"
        );
        assert_eq!(candles[1].low.to_string(), "59775");
        assert!(candles[1].is_final);
        assert!(!candles[2].is_final);
        assert_eq!(candles[2].source.to_string(), "bitget.rest");
        assert_eq!(candles[2].instrument_id.to_string(), "bitget:perp:BTCUSDT");
        let monthly = include_bytes!("../fixtures/bitget/history_candles_1Mutc.json");
        let months = series("bitget:perp:BTCUSDT", Timeframe::Month);
        let bars = parse_candles(200, monthly, &months, 6, 1_795_349_266_575).unwrap();
        assert_eq!(bars.len(), 6);
        assert!(bars.iter().all(|bar| bar.is_final));
        assert_eq!(bars[5].end_ms, 1_793_491_200_000);
    }

    /// Reads spot quote volume after the USDT volume column.
    #[test]
    fn parses_spot_candles() {
        let body = include_bytes!("../fixtures/bitget/spot_candles_1min.json");
        let series = series("bitget:spot:ETHBTC", Timeframe::Minute);
        let candles = parse_candles(200, body, &series, 7, 1_795_277_530_875).unwrap();
        assert_eq!(candles.len(), 3);
        assert_eq!(candles[0].open.to_string(), "0.03912");
        assert_eq!(candles[0].quote_turnover.unwrap().to_string(), "0.489175");
        assert!(candles[1].is_final);
        assert!(!candles[2].is_final);
    }

    /// Maps throttles and unknown symbols and rejects malformed rows.
    #[test]
    fn maps_rest_failures() {
        let series = series("bitget:perp:BTCUSDT", Timeframe::Minute);
        let throttled = include_bytes!("../fixtures/bitget/rate_limited.json");
        assert!(matches!(
            parse_candles(429, throttled, &series, 6, 0),
            Err(MarketError::RateLimited)
        ));
        let unknown = include_bytes!("../fixtures/bitget/symbol_missing.json");
        assert!(matches!(
            parse_candles(400, unknown, &series, 6, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        for (status, malformed) in [
            (
                200,
                &br#"{"code":"00000","data":[["1795277410000","1","1","1","1","1","1"]]}"#[..],
            ),
            (
                200,
                br#"{"code":"00000","data":[["1795277400000","1e3","1","1","1","1","1"]]}"#,
            ),
            (
                200,
                br#"{"code":"00000","data":[["1795277400000","1","1","1","1","-1","1"]]}"#,
            ),
            (
                200,
                br#"{"code":"00000","data":[["1795277400000","1","1","1","1","1"]]}"#,
            ),
            (200, br#"{"code":"00000","data":null}"#),
            (200, br#"{"code":"40001","msg":"error","data":null}"#),
            (500, br#"{"code":"00000","data":[]}"#),
            (200, b"<html>"),
        ] {
            assert!(matches!(
                parse_candles(status, malformed, &series, 6, 0),
                Err(MarketError::Unavailable)
            ));
        }
    }

    /// Parses the captured futures push and ignores replies and pongs.
    #[test]
    fn parses_captured_futures_stream() {
        let capture: Value =
            serde_json::from_str(include_str!("../fixtures/bitget/ws_kline_1m.json")).unwrap();
        let frames: Vec<&str> = capture["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| frame.as_str().unwrap())
            .collect();
        let series = series("bitget:perp:BTCUSDT", Timeframe::Minute);
        let channel = arg("USDT-FUTURES", "candle1m", "BTCUSDT");
        let now = 1_795_277_392_068;
        assert!(
            parse_frame(frames[0], &series, &channel, now)
                .unwrap()
                .is_empty()
        );
        let forming = parse_frame(frames[1], &series, &channel, now).unwrap();
        assert_eq!(forming.len(), 1);
        assert_eq!(forming[0].start_ms, 1_795_277_340_000);
        assert_eq!(forming[0].close.to_string(), "59808.5");
        assert_eq!(
            forming[0].quote_turnover.unwrap().to_string(),
            "328700.49286"
        );
        assert_eq!(forming[0].event_ts_ms, Some(1_795_277_364_105));
        assert_eq!(forming[0].source.to_string(), "bitget.ws");
        assert!(!forming[0].is_final);
        let other = arg("USDT-FUTURES", "candle1m", "ETHUSDT");
        assert!(
            parse_frame(frames[1], &series, &other, now)
                .unwrap()
                .is_empty()
        );
    }

    /// Keeps a snapshot's newest bar, closes bars on rollover and maps errors.
    #[test]
    fn parses_spot_stream_and_infers_closure() {
        let frames: Vec<String> =
            serde_json::from_str(include_str!("../fixtures/bitget/ws_spot_candle_1m.json"))
                .unwrap();
        let series = series("bitget:spot:ETHBTC", Timeframe::Minute);
        let channel = arg("SPOT", "candle1m", "ETHBTC");
        let now = 1_795_277_521_000;
        let mut closer = Closer::default();
        assert!(
            parse_frame(&frames[0], &series, &channel, now)
                .unwrap()
                .is_empty()
        );
        let snapshot = parse_frame(&frames[1], &series, &channel, now).unwrap();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].start_ms, 1_795_277_460_000);
        assert_eq!(snapshot[0].quote_turnover.unwrap().to_string(), "0.3226705");
        let held = closer.apply(snapshot, 1_795_277_470_000);
        assert!(!held[0].is_final);
        let update = parse_frame(&frames[2], &series, &channel, now).unwrap();
        let rollover = closer.apply(update, now);
        assert_eq!(rollover.len(), 2);
        assert!(rollover[0].is_final);
        assert_eq!(rollover[0].start_ms, 1_795_277_460_000);
        assert!(!rollover[1].is_final);
        let stale = parse_frame(&frames[1], &series, &channel, now).unwrap();
        assert!(closer.apply(stale, now).is_empty());
        assert!(
            parse_frame(&frames[3], &series, &channel, now)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            parse_frame(&frames[4], &series, &channel, now),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_frame(
                r#"{"event":"error","code":30001,"msg":"instId:ETHBTX doesn't exist"}"#,
                &series,
                &channel,
                now
            ),
            Err(MarketError::Unavailable)
        ));
        assert!(parse_frame("not json", &series, &channel, now).is_err());
    }

    /// Keeps rows inside the window once per start.
    #[test]
    fn clips_rows_to_the_requested_window() {
        let body = include_bytes!("../fixtures/bitget/candles_5m.json");
        let series = series("bitget:perp:BTCUSDT", Timeframe::FiveMinutes);
        let mut rows = parse_candles(200, body, &series, 6, 0).unwrap();
        rows.push(rows[2].clone());
        let kept = within(rows, 1_795_277_100_000, 1_795_277_700_000);
        let starts: Vec<_> = kept.iter().map(|row| row.start_ms).collect();
        assert_eq!(starts, [1_795_277_100_000, 1_795_277_400_000]);
    }
}
