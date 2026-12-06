// SPDX-License-Identifier: MIT
//! OKX v5 public spot and USDT-margined perpetual swap candles.
//!
//! Joseph IDs use the OKX `instId`: `okx:spot:BTC-USDT` and
//! `okx:perp:BTC-USDT-SWAP`. Recent history uses `GET /api/v5/market/candles`
//! and older pages `GET /api/v5/market/history-candles`; live bars use the
//! business WebSocket `candle{bar}` channel. Daily and longer bars use the
//! UTC-aligned `utc` intervals. [OKX market data](https://www.okx.com/docs-v5/en/#public-data-rest-api-get-candlesticks)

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

/// Rows per page; `history-candles` returns at most 100.
const PAGE: u64 = 100;
/// Newest bars that `candles` serves; older pages use `history-candles`.
const RECENT_BARS: i64 = 1_440;
/// Application heartbeat accepted by OKX.
const PING: &str = "ping";
/// Period between heartbeats, below OKX's 30-second inactivity limit.
const PING_EVERY: Duration = Duration::from_secs(20);
/// Longest silence tolerated on a quiet candle channel.
const IDLE: Duration = Duration::from_secs(45);
/// History provenance label.
const REST: Source = Source::new(Venue::Okx, Transport::Rest);
/// Stream provenance label.
const WS: Source = Source::new(Venue::Okx, Transport::WebSocket);
/// Candle intervals that fall on the shared UTC grid.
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

/// Public OKX REST origin and business WebSocket URL.
pub struct OkxEndpoints {
    /// HTTP origin serving `/api/v5/market/*`.
    pub rest: String,
    /// Business WebSocket URL that carries candle channels.
    pub ws: String,
}

impl Default for OkxEndpoints {
    /// Uses the public production endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://www.okx.com".into(),
            ws: "wss://ws.okx.com:8443/ws/v5/business".into(),
        }
    }
}

/// Converts OKX REST candles and candle channel updates to Joseph candles.
pub struct Okx {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: OkxEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

/// Resolves `instrument` to its `instId` and whether it is a swap. Spot IDs
/// are `BASE-QUOTE`; perpetual IDs are `BASE-USDT-SWAP`. Others return InvalidRequest.
pub(crate) fn inst_id(instrument: &Instrument) -> Result<(&str, bool), MarketError> {
    let invalid = MarketError::InvalidRequest("invalid OKX instrument ID");
    let id = instrument.venue_market_id();
    let swap = match (instrument.venue(), instrument.market_type()) {
        (Venue::Okx, MarketType::Spot) => false,
        (Venue::Okx, MarketType::Perp) => true,
        _ => return Err(invalid),
    };
    let parts: Vec<_> = id.split('-').collect();
    let shape = if swap {
        matches!(parts.as_slice(), [_, "USDT", "SWAP"])
    } else {
        parts.len() == 2
    };
    let tokens = parts.iter().all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    });
    if shape && tokens && id.len() <= 32 {
        Ok((id, swap))
    } else {
        Err(invalid)
    }
}

/// Returns OKX's UTC-aligned bar token for `timeframe`, if it has one.
fn bar(timeframe: Timeframe) -> Option<&'static str> {
    Some(match timeframe {
        Timeframe::Minute => "1m",
        Timeframe::ThreeMinutes => "3m",
        Timeframe::FiveMinutes => "5m",
        Timeframe::FifteenMinutes => "15m",
        Timeframe::ThirtyMinutes => "30m",
        Timeframe::Hour => "1H",
        Timeframe::TwoHours => "2H",
        Timeframe::FourHours => "4H",
        Timeframe::SixHours => "6Hutc",
        Timeframe::TwelveHours => "12Hutc",
        Timeframe::Day => "1Dutc",
        Timeframe::Week => "1Wutc",
        Timeframe::Month => "1Mutc",
        Timeframe::EightHours => return None,
    })
}

/// Returns the bar token for a validated `series`.
fn series_bar(series: &Series) -> Result<&'static str, MarketError> {
    bar(series.timeframe).ok_or(MarketError::InvalidRequest(
        "timeframe is not offered by the venue",
    ))
}

impl Okx {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: OkxEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
        })
    }

    /// Requests up to `bars` candles of `series` opening in `[start, end)`.
    /// Pages within the newest 1,440 bars use `candles`, older ones `history-candles`.
    async fn page(
        &self,
        series: &Series,
        start: u64,
        end: u64,
        bars: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let (id, swap) = inst_id(&series.instrument)?;
        let now = self.clock.now_ms();
        let timeframe = series.timeframe;
        let recent = timeframe
            .floor(now)
            .and_then(|current| timeframe.shift(current, 1 - RECENT_BARS))
            .is_some_and(|oldest| start >= oldest);
        let path = if recent {
            "/api/v5/market/candles"
        } else {
            "/api/v5/market/history-candles"
        };
        let url = format!("{}{path}", self.endpoints.rest.trim_end_matches('/'));
        let mut query = vec![
            ("instId", id.to_owned()),
            ("bar", series_bar(series)?.to_owned()),
            ("after", end.to_string()),
            ("limit", bars.to_string()),
        ];
        if let Some(before) = start.checked_sub(1) {
            query.push(("before", before.to_string()));
        }
        let reply = http::send(self.http.get(url).query(&query), MAX_RESPONSE_BYTES).await?;
        parse_candles(reply.status, &reply.body, series, swap, now)
    }

    /// Pages `window` backwards in requests of at most 100 candles.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        page_backward(&window, PAGE, |start, end, bars| {
            self.page(series, start, end, bars)
        })
        .await
    }

    /// Subscribes to the candle channel of `series` on the business WebSocket.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        let (id, swap) = inst_id(&series.instrument)?;
        let channel = format!("candle{}", series_bar(&series)?);
        let subscribe = serde_json::json!({
            "op": "subscribe",
            "args": [{"channel": channel, "instId": id}],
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
        let id = id.to_owned();
        Ok(Box::pin(async_stream::try_stream! {
            while let Some(frame) = frames.next().await {
                let frame = frame?;
                for candle in parse_frame(&frame, &series, &channel, &id, swap, clock.now_ms())? {
                    yield candle;
                }
            }
        }))
    }
}

impl MarketDataPort for Okx {
    /// Serves spot and USDT swap IDs at OKX's UTC-aligned intervals.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        inst_id(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: PAGE,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Reports live REST provenance for OKX history.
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

/// Common v5 REST envelope.
#[derive(Deserialize)]
struct Reply {
    /// `"0"` on success, otherwise an OKX error code.
    code: String,
    /// Candle rows sorted newest first.
    #[serde(default)]
    data: Vec<Row>,
}

/// Positional candle: start ms, open, high, low, close, `vol`, `volCcy`,
/// `volCcyQuote` and the `confirm` flag. `vol` is in base currency for spot
/// and in contracts for swaps, where `volCcy` is in base currency.
#[derive(Deserialize)]
struct Row(
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
);

/// Maps an OKX error `code` to a market error: 50011 and 50061 are
/// throttles, 51000 and 51001 reject the instrument, others are failures.
fn code_error(code: &str) -> MarketError {
    match code {
        "50011" | "50061" => MarketError::RateLimited,
        "51000" | "51001" => MarketError::InvalidRequest("instrument is not listed by the venue"),
        _ => MarketError::Unavailable,
    }
}

/// Converts `row` to a `series` candle with `swap` volume semantics and the
/// given `source`, receipt time `now_ms` and closure rule.
fn row_candle(
    row: Row,
    series: &Series,
    swap: bool,
    source: Source,
    now_ms: u64,
) -> Result<Candle, MarketError> {
    let Row(start, open, high, low, close, vol, vol_ccy, vol_quote, confirm) = row;
    let confirmed = match confirm.as_str() {
        "0" => false,
        "1" => true,
        _ => return Err(MarketError::Unavailable),
    };
    let start_ms = integer(&start)?;
    let end_ms = series
        .timeframe
        .end_of(start_ms)
        .ok_or(MarketError::Unavailable)?;
    let is_final = if source == WS {
        pushed_final(confirmed, end_ms, now_ms)
    } else {
        rest_final(end_ms, now_ms)
    };
    candle(
        series,
        Ohlcv {
            start_ms,
            end_ms: None,
            open: exact_decimal(&open)?,
            high: exact_decimal(&high)?,
            low: exact_decimal(&low)?,
            close: exact_decimal(&close)?,
            base_volume: exact_decimal(if swap { &vol_ccy } else { &vol })?,
            quote_turnover: Some(exact_decimal(&vol_quote)?),
            trade_count: None,
        },
        Receipt {
            source,
            feed_state: FeedState::Live,
            received_at_ms: now_ms,
            event_ts_ms: None,
            is_final,
        },
    )
}

/// Parses a candles response with HTTP `status` and `body` for `series`,
/// using `swap` volume semantics, at receipt time `now_ms`. Throttle and
/// instrument codes map as in `code_error`; malformed data return
/// Unavailable. Rows come back ascending.
pub(crate) fn parse_candles(
    status: u16,
    body: &[u8],
    series: &Series,
    swap: bool,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let reply: Reply = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    if reply.code != "0" {
        return Err(code_error(&reply.code));
    }
    if status != 200 {
        return Err(MarketError::Unavailable);
    }
    reply
        .data
        .into_iter()
        .rev()
        .map(|row| row_candle(row, series, swap, REST, now_ms))
        .collect()
}

/// WebSocket message: an event reply or a channel push.
#[derive(Deserialize)]
struct Frame {
    /// Event name such as `subscribe` or `error`.
    event: Option<String>,
    /// Error code of an `error` event.
    code: Option<String>,
    /// Channel identity of a push.
    arg: Option<Arg>,
    /// Candle rows of a push.
    data: Option<Vec<Row>>,
}

/// Channel identity of a push.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Arg {
    /// Channel name such as `candle1m`.
    channel: String,
    /// Instrument ID.
    inst_id: String,
}

/// Parses a WebSocket text `raw` for `series` on `channel` and `inst_id`,
/// using `swap` volume semantics, at receipt time `now_ms`. Pongs, event
/// replies and other channels return no candles; an error event maps as in
/// `code_error`; malformed pushes return Unavailable.
pub(crate) fn parse_frame(
    raw: &str,
    series: &Series,
    channel: &str,
    inst_id: &str,
    swap: bool,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    if raw == "pong" {
        return Ok(Vec::new());
    }
    let frame: Frame = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if frame.event.as_deref() == Some("error") {
        return Err(code_error(frame.code.as_deref().unwrap_or_default()));
    }
    let (Some(arg), Some(data)) = (frame.arg, frame.data) else {
        return Ok(Vec::new());
    };
    if arg.channel != channel || arg.inst_id != inst_id {
        return Ok(Vec::new());
    }
    let mut candles = data
        .into_iter()
        .map(|row| row_candle(row, series, swap, WS, now_ms))
        .collect::<Result<Vec<_>, _>>()?;
    candles.sort_by_key(|candle| candle.start_ms);
    Ok(candles)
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

    /// Accepts spot pairs and USDT swaps and rejects other shapes.
    #[test]
    fn resolves_instrument_ids() {
        let spot: Instrument = "okx:spot:BTC-USDT".parse().unwrap();
        assert_eq!(inst_id(&spot).unwrap(), ("BTC-USDT", false));
        let swap: Instrument = "okx:perp:BTC-USDT-SWAP".parse().unwrap();
        assert_eq!(inst_id(&swap).unwrap(), ("BTC-USDT-SWAP", true));
        for rejected in [
            "okx:spot:BTCUSDT",
            "okx:spot:BTC-USDT-SWAP",
            "okx:perp:BTC-USD-SWAP",
            "okx:perp:BTC-USDT",
            "okx:future:BTC-USDT-250328",
            "okx:spot:btc-usdt",
            "bybit:spot:BTC-USDT",
        ] {
            let instrument: Instrument = rejected.parse().unwrap();
            assert!(matches!(
                inst_id(&instrument),
                Err(MarketError::InvalidRequest(_))
            ));
        }
        assert_eq!(bar(Timeframe::Day), Some("1Dutc"));
        assert!(bar(Timeframe::EightHours).is_none());
    }

    /// Uses base volume from `vol` for spot and `volCcy` for swaps.
    #[test]
    fn parses_rest_fixtures() {
        let now = 1_700_000_150_000;
        let spot = series("okx:spot:BTC-USDT", Timeframe::Minute);
        let body = include_bytes!("../fixtures/okx/candles_spot_1m.json");
        let candles = parse_candles(200, body, &spot, false, now).unwrap();
        assert_eq!(candles.len(), 3);
        assert_eq!(candles[0].start_ms, 1_699_999_980_000);
        assert_eq!(candles[0].base_volume.to_string(), "12.5");
        assert_eq!(candles[0].quote_turnover.unwrap().to_string(), "462537.5");
        assert!(candles[1].is_final);
        assert!(!candles[2].is_final);
        assert_eq!(candles[2].source.to_string(), "okx.rest");
        let swap = series("okx:perp:BTC-USDT-SWAP", Timeframe::Minute);
        let body = include_bytes!("../fixtures/okx/candles_swap_1m.json");
        let candles = parse_candles(200, body, &swap, true, now).unwrap();
        assert_eq!(candles[0].base_volume.to_string(), "1.25");
        assert_eq!(
            candles[0].instrument_id.to_string(),
            "okx:perp:BTC-USDT-SWAP"
        );
    }

    /// Maps throttles and unknown instruments and rejects malformed rows.
    #[test]
    fn maps_rest_failures() {
        let spot = series("okx:spot:BTC-USDT", Timeframe::Minute);
        let throttled = include_bytes!("../fixtures/okx/rate_limited.json");
        assert!(matches!(
            parse_candles(429, throttled, &spot, false, 0),
            Err(MarketError::RateLimited)
        ));
        let unknown = br#"{"code":"51001","msg":"Instrument ID does not exist","data":[]}"#;
        assert!(matches!(
            parse_candles(200, unknown, &spot, false, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        for malformed in [
            &br#"{"code":"0","data":[["1700000010000","1","1","1","1","1","1","1","1"]]}"#[..],
            br#"{"code":"0","data":[["1700000040000","1","1","1","1","1","1","1","2"]]}"#,
            br#"{"code":"0","data":[["1700000040000","NaN","1","1","1","1","1","1","1"]]}"#,
            br#"{"code":"0","data":[["1700000040000","1","1","1","1","1"]]}"#,
            b"{}",
        ] {
            assert!(matches!(
                parse_candles(200, malformed, &spot, false, 0),
                Err(MarketError::Unavailable)
            ));
        }
    }

    /// Parses forming and confirmed pushes and ignores pongs and acknowledgements.
    #[test]
    fn parses_stream_fixture() {
        let fixture: Vec<String> =
            serde_json::from_str(include_str!("../fixtures/okx/ws_candle_1m.json")).unwrap();
        let swap = series("okx:perp:BTC-USDT-SWAP", Timeframe::Minute);
        let parse =
            |raw: &str, now| parse_frame(raw, &swap, "candle1m", "BTC-USDT-SWAP", true, now);
        let now = 1_700_000_100_100;
        assert!(parse(&fixture[0], now).unwrap().is_empty());
        let forming = parse(&fixture[1], now).unwrap();
        assert!(!forming[0].is_final);
        assert_eq!(forming[0].base_volume.to_string(), "0.42");
        assert_eq!(forming[0].source.to_string(), "okx.ws");
        assert!(parse(&fixture[2], now).unwrap()[0].is_final);
        assert!(!parse(&fixture[2], 1_700_000_090_000).unwrap()[0].is_final);
        assert!(parse("pong", now).unwrap().is_empty());
        assert!(matches!(
            parse(
                r#"{"event":"error","code":"60012","msg":"Invalid request"}"#,
                now
            ),
            Err(MarketError::Unavailable)
        ));
        assert!(parse("{\"arg\":", now).is_err());
    }
}
