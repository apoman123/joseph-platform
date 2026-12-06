// SPDX-License-Identifier: MIT
//! Binance public spot and USDⓈ-M perpetual candles.

use crate::{
    http::{self, MAX_RESPONSE_BYTES},
    normalize::exact_decimal,
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{
    BuyVolumeMethod, Candle, FeedState, Instrument, MarketType, Source, Timeframe, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError, Series,
};
use rust_decimal::Decimal;
use serde::{Deserialize, de::IgnoredAny};
use std::{sync::Arc, time::Duration};

/// Longest silence tolerated on a kline stream.
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// The kline intervals served natively, as in the Python adapter: `8h`,
/// like `10m` and `45m`, is folded from shorter bars by the engine, so both
/// services label and build it alike.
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

/// Subset of public Binance endpoints for spot and perpetual history and updates.
pub struct BinanceEndpoints {
    /// HTTP origin serving the spot `/api/v3/klines` path.
    pub spot_rest: String,
    /// Base WebSocket URL ending in the spot `/ws` path.
    pub spot_ws: String,
    /// HTTP origin serving the USDⓈ-M `/fapi/v1/klines` path.
    pub perpetual_rest: String,
    /// Base WebSocket URL ending in the USDⓈ-M `/market/ws` path.
    pub perpetual_ws: String,
}

impl Default for BinanceEndpoints {
    /// Uses the public market data endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            spot_rest: "https://data-api.binance.vision".into(),
            spot_ws: "wss://data-stream.binance.vision/ws".into(),
            perpetual_rest: "https://fapi.binance.com".into(),
            perpetual_ws: "wss://fstream.binance.com/market/ws".into(),
        }
    }
}

/// Converts Binance REST klines and native WebSocket updates to Joseph candles.
pub struct Binance {
    /// Shared bounded HTTP client, also used by the spot overview.
    pub(crate) http: reqwest::Client,
    /// Configured venue endpoints.
    pub(crate) endpoints: BinanceEndpoints,
    /// UTC receipt clock.
    pub(crate) clock: Arc<dyn Clock>,
}

/// Returns whether `instrument` is a Binance perpetual after checking that it
/// is a Binance spot or perpetual ID with an uppercase native symbol of 1–32
/// letters, digits or underscores. Other IDs return InvalidRequest.
pub(crate) fn perpetual(instrument: &Instrument) -> Result<bool, MarketError> {
    let symbol = instrument.venue_market_id();
    let perpetual = match (instrument.venue(), instrument.market_type()) {
        (Venue::Binance, MarketType::Spot) => false,
        (Venue::Binance, MarketType::Perp) => true,
        _ => return Err(MarketError::InvalidRequest("invalid Binance market ID")),
    };
    if symbol.len() > 32
        || !symbol
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(MarketError::InvalidRequest("invalid Binance symbol"));
    }
    Ok(perpetual)
}

impl Binance {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: BinanceEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
        })
    }

    /// Pages up to `window.limit` rows inside the requested time window.
    /// Returns Unavailable for malformed data and RateLimited on HTTP 429 or 418.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let (base, path, page_limit) = if perpetual(&window.series.instrument)? {
            (&self.endpoints.perpetual_rest, "/fapi/v1/klines", 1_500)
        } else {
            (&self.endpoints.spot_rest, "/api/v3/klines", 1_000)
        };
        let url = format!("{}{path}", base.trim_end_matches('/'));
        let mut start = window.from_ms;
        let mut candles = Vec::new();
        while start < window.to_ms && (candles.len() as u64) < window.limit {
            let limit = page_limit.min(window.limit - candles.len() as u64);
            let request = self.http.get(&url).query(&[
                (
                    "symbol",
                    window.series.instrument.venue_market_id().to_owned(),
                ),
                ("interval", window.series.timeframe.to_string()),
                ("startTime", start.to_string()),
                ("endTime", (window.to_ms - 1).to_string()),
                ("limit", limit.to_string()),
            ]);
            let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
            if !(200..300).contains(&reply.status) {
                return Err(MarketError::Unavailable);
            }
            let rows: Vec<RestRow> =
                serde_json::from_slice(&reply.body).map_err(|_| MarketError::Unavailable)?;
            let full_page = rows.len() as u64 == limit;
            if rows.len() as u64 > limit {
                return Err(MarketError::Unavailable);
            }
            let now = self.clock.now_ms();
            for row in rows {
                let candle = row.candle(&window.series, now)?;
                if candle.start_ms < start || candle.start_ms >= window.to_ms {
                    return Err(MarketError::Unavailable);
                }
                start = candle.end_ms;
                candles.push(candle);
            }
            if !full_page {
                break;
            }
        }
        Ok(candles)
    }

    /// Starts a WebSocket for `series` with a connection and idle timeout.
    /// Replies to Binance ping frames and releases the socket on stream drop.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        let base = if perpetual(&series.instrument)? {
            &self.endpoints.perpetual_ws
        } else {
            &self.endpoints.spot_ws
        };
        let url = format!(
            "{}/{}@kline_{}",
            base.trim_end_matches('/'),
            series.instrument.venue_market_id().to_ascii_lowercase(),
            series.timeframe
        );
        let mut frames = ws::open(ws::Channel {
            url,
            subscribe: None,
            keepalive: None,
            idle: STREAM_IDLE_TIMEOUT,
        })
        .await?;
        let clock = self.clock.clone();
        Ok(Box::pin(async_stream::try_stream! {
            while let Some(frame) = frames.next().await {
                if let Some(candle) = parse_frame(&frame?, &series, clock.now_ms())? {
                    yield candle;
                }
            }
        }))
    }
}

impl MarketDataPort for Binance {
    /// Serves Binance spot and perpetual symbols at every v1 interval.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        let history_page = if perpetual(instrument)? { 1_500 } else { 1_000 };
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Returns the observed state and REST source for Binance history.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, Source::BINANCE_REST)
    }

    /// Returns candle history for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(self.fetch(window))
    }

    /// Opens and returns the native candle stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }
}

/// Positional kline response from either REST endpoint.
/// Fields are open time, OHLC, base volume, inclusive close time,
/// quote turnover, trade count, taker BTC volume, taker quote turnover and ignore.
#[derive(Deserialize)]
pub(crate) struct RestRow(
    pub(crate) u64,
    pub(crate) String,
    pub(crate) String,
    pub(crate) String,
    pub(crate) String,
    pub(crate) String,
    pub(crate) u64,
    pub(crate) String,
    pub(crate) u64,
    pub(crate) String,
    IgnoredAny,
    IgnoredAny,
);

impl RestRow {
    /// Normalizes one row for `series` received at `now_ms`.
    /// Returns Unavailable for prices or boundaries outside the supported format.
    pub(crate) fn candle(self, series: &Series, now_ms: u64) -> Result<Candle, MarketError> {
        let Self(start, open, high, low, close, volume, end, quote, trades, taker, _, _) = self;
        build_candle(
            Kline {
                start,
                end,
                open,
                high,
                low,
                close,
                volume,
                quote,
                trades,
                taker,
            },
            series,
            now_ms,
            None,
        )
    }
}

/// WebSocket JSON envelope; an acknowledgement has no kline.
#[derive(Deserialize)]
struct Frame {
    /// Venue event timestamp in UTC milliseconds, absent on an acknowledgement.
    #[serde(rename = "E")]
    event_ms: Option<u64>,
    /// Kline payload, absent on an acknowledgement.
    k: Option<WsKline>,
}

/// Venue kline and subscription identity from a native WebSocket frame.
#[derive(Deserialize)]
struct WsKline {
    /// Venue market ID.
    #[serde(rename = "s")]
    symbol: String,
    /// Raw interval token.
    #[serde(rename = "i")]
    interval: String,
    /// Venue's finality flag.
    #[serde(rename = "x")]
    closed: bool,
    /// Numeric fields used by both transports.
    #[serde(flatten)]
    data: Kline,
}

/// Binance candle values in the exchange's original precision and units.
#[derive(Deserialize)]
struct Kline {
    /// Inclusive candle open time in UTC milliseconds.
    #[serde(rename = "t")]
    start: u64,
    /// Inclusive close time in UTC milliseconds.
    #[serde(rename = "T")]
    end: u64,
    /// Open price in USDT.
    #[serde(rename = "o")]
    open: String,
    /// High price in USDT.
    #[serde(rename = "h")]
    high: String,
    /// Low price in USDT.
    #[serde(rename = "l")]
    low: String,
    /// Last or close price in USDT.
    #[serde(rename = "c")]
    close: String,
    /// Base volume in BTC.
    #[serde(rename = "v")]
    volume: String,
    /// Quote turnover in USDT.
    #[serde(rename = "q")]
    quote: String,
    /// Venue trade count.
    #[serde(rename = "n")]
    trades: u64,
    /// Taker-buy volume in BTC.
    #[serde(rename = "V")]
    taker: String,
}

/// Parses `raw` WS JSON for `series` at receipt time `now_ms`.
/// Acknowledgements and other series return None. Invalid frames return Unavailable.
fn parse_frame(raw: &str, series: &Series, now_ms: u64) -> Result<Option<Candle>, MarketError> {
    let frame: Frame = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    let Some(bar) = frame.k else {
        return Ok(None);
    };
    if bar.symbol != series.instrument.venue_market_id()
        || bar.interval != series.timeframe.to_string()
    {
        return Ok(None);
    }
    let event_ms = frame.event_ms.ok_or(MarketError::Unavailable)?;
    build_candle(bar.data, series, now_ms, Some((event_ms, bar.closed))).map(Some)
}

/// Converts `data` to a canonical `series` candle using UTC receipt time
/// `now_ms` and optional (event time, venue finality) `live` metadata.
/// Returns Unavailable for off-grid timestamps or non-exact decimal fields.
fn build_candle(
    data: Kline,
    series: &Series,
    now_ms: u64,
    live: Option<(u64, bool)>,
) -> Result<Candle, MarketError> {
    let end_ms = validated_end(series.timeframe, data.start, data.end)?;
    let open = exact_decimal(&data.open)?;
    let high = exact_decimal(&data.high)?.max(open);
    let low = exact_decimal(&data.low)?.min(open);
    let close = exact_decimal(&data.close)?;
    let base_volume = exact_decimal(&data.volume)?.max(Decimal::ZERO);
    let quote_turnover = exact_decimal(&data.quote)?;
    if quote_turnover < Decimal::ZERO {
        return Err(MarketError::Unavailable);
    }
    let taker = exact_decimal(&data.taker)?.clamp(Decimal::ZERO, base_volume);
    let (source, event_ts_ms, is_final) = match live {
        Some((event, final_flag)) => (
            Source::BINANCE_WS,
            Some(event),
            final_flag && end_ms <= now_ms.saturating_add(1_000),
        ),
        None => (Source::BINANCE_REST, None, end_ms <= now_ms),
    };
    Ok(Candle {
        instrument_id: series.instrument.clone(),
        timeframe: series.timeframe,
        start_ms: data.start,
        end_ms,
        open,
        high: high.max(close),
        low: low.min(close),
        close,
        base_volume,
        quote_turnover: Some(quote_turnover),
        trade_count: Some(data.trades),
        taker_buy_base_volume: Some(taker),
        taker_buy_method: Some(BuyVolumeMethod::Taker),
        is_final,
        revision: 0,
        source,
        feed_state: FeedState::Live,
        received_at_ms: now_ms,
        event_ts_ms,
    })
}

/// Converts inclusive `end` to an exclusive boundary for the UTC `timeframe`
/// and `start`. Returns Unavailable for overflowing or misaligned timestamps.
fn validated_end(timeframe: Timeframe, start: u64, end: u64) -> Result<u64, MarketError> {
    let exclusive = end.checked_add(1).ok_or(MarketError::Unavailable)?;
    if timeframe.end_of(start) != Some(exclusive) {
        return Err(MarketError::Unavailable);
    }
    Ok(exclusive)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses Joseph's existing USDⓈ-M WebSocket capture and ignores its acknowledgement.
    #[test]
    fn parses_perpetual_ws_capture() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../joseph-market-engine/fixtures/venues/binance/ws_kline_1m.json"
        ))
        .unwrap();
        let series = Series {
            instrument: "binance:perp:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Minute,
        };
        let now = fixture["captured_at_ms"].as_u64().unwrap();
        let frames = fixture["frames"].as_array().unwrap();
        assert!(
            parse_frame(frames[0].as_str().unwrap(), &series, now)
                .unwrap()
                .is_none()
        );
        let candle = parse_frame(frames[1].as_str().unwrap(), &series, now)
            .unwrap()
            .unwrap();
        assert_eq!(candle.close.to_string(), "59814.1");
        assert_eq!(candle.end_ms, 1_795_277_400_000);
        assert_eq!(candle.event_ts_ms, Some(now));
        assert!(!candle.is_final);
    }

    /// Keeps the former Binance symbol rules after the generic ID parser.
    #[test]
    fn rejects_non_binance_symbols() {
        for accepted in ["binance:spot:BTCUSDT", "binance:perp:BTCUSDT_260327"] {
            assert!(perpetual(&accepted.parse().unwrap()).is_ok());
        }
        for rejected in [
            "binance:spot:ETH/USDT",
            "binance:spot:btcusdt",
            "binance:future:BTCUSDT",
            "bybit:perp:BTCUSDT",
        ] {
            assert!(matches!(
                perpetual(&rejected.parse().unwrap()),
                Err(MarketError::InvalidRequest(_))
            ));
        }
    }
}
