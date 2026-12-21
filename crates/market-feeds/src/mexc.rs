// SPDX-License-Identifier: MIT
//! MEXC futures (contract API) USDT perpetual candles.
//!
//! Joseph IDs follow the Market service: `mexc:perp:BTC_USDT`. History uses
//! `GET /api/v1/contract/kline/{symbol}` with epoch-second bounds and at most
//! 2,000 bars per request. Volumes are counted in contracts and converted to
//! base units with the contract's `contractSize` from
//! `GET /api/v1/contract/detail`.
//!
//! Live bars use `sub.kline` on the Protobuf WebSocket
//! (`wss://contract.mexc.com/edge?Trans-Protocol=Protobuf`); MEXC retired the
//! JSON market-data pushes on 2026-12-01. Requests, acknowledgements, errors
//! and pongs stay JSON text, while pushes are binary `ContractWrapper`
//! messages that carry a `WsKLine`. The messages below transcribe the official
//! definitions vendored in `proto/mexc` (Apache-2.0, see its `NOTICE`), and a
//! unit test checks the transcription against those files. Legacy JSON
//! `push.kline` text frames are still parsed. Kline pushes never flag a
//! closed bar, so when a later bar starts the adapter confirms the previous
//! bar over REST and emits it as final.
//! [MEXC candlesticks](https://www.mexc.com/api-docs/futures/market-endpoints/get-candlestick-data)
//! · [MEXC Protobuf integration](https://www.mexc.com/api-docs/futures/websocket-api/protocol-buffers-integration)
//! · [MEXC error codes](https://www.mexc.com/api-docs/futures/error-code)

use crate::{
    http::{self, MAX_RESPONSE_BYTES},
    normalize::{Ohlcv, Receipt, candle, exact_decimal, number_decimal, page_backward, rest_final},
    ws::{self, Frame},
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError, Series,
};
use prost::Message as _;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Number, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// Largest number of bars one kline request returns.
const PAGE: u64 = 2_000;
/// Largest contract-detail response accepted.
const MAX_DETAIL_BYTES: usize = 256 * 1024;
/// Application heartbeat; MEXC closes connections silent for a minute.
const PING: &str = r#"{"method":"ping"}"#;
/// Period between application heartbeats.
const PING_EVERY: Duration = Duration::from_secs(15);
/// Longest silence tolerated; pongs arrive at least every heartbeat.
const IDLE: Duration = Duration::from_secs(45);
/// History and closed-bar confirmation provenance label.
const REST: Source = Source::new(Venue::Mexc, Transport::Rest);
/// Stream provenance label.
const WS: Source = Source::new(Venue::Mexc, Transport::WebSocket);
/// MEXC code for requests that are too frequent.
const TOO_FREQUENT: i64 = 510;
/// MEXC codes for a contract that does not exist or is not activated.
const UNKNOWN_CONTRACT: [i64; 2] = [1001, 1002];
/// `futureType` of a perpetual contract.
const PERPETUAL: i64 = 1;
/// Kline intervals that Joseph verified on the shared UTC grid. MEXC also
/// documents `Hour8`, which Joseph has not verified and does not offer.
const TIMEFRAMES: &[Timeframe] = &[
    Timeframe::Minute,
    Timeframe::FiveMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::ThirtyMinutes,
    Timeframe::Hour,
    Timeframe::FourHours,
    Timeframe::Day,
    Timeframe::Week,
    Timeframe::Month,
];

/// Public MEXC futures REST origin and Protobuf WebSocket URL.
pub struct MexcEndpoints {
    /// HTTP origin serving `/api/v1/contract/*`.
    pub rest: String,
    /// Futures WebSocket URL selecting Protobuf pushes.
    pub ws: String,
}

impl Default for MexcEndpoints {
    /// Uses the public production endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://contract.mexc.com".into(),
            ws: "wss://contract.mexc.com/edge?Trans-Protocol=Protobuf".into(),
        }
    }
}

/// Converts MEXC futures klines and Protobuf kline pushes to Joseph candles.
pub struct Mexc {
    /// REST client shared with live streams for closed-bar confirmation.
    pub(crate) rest: Arc<Rest>,
    /// Protobuf WebSocket URL.
    pub(crate) ws: String,
}

/// REST access and the contract-size cache.
pub(crate) struct Rest {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// HTTP origin without a trailing slash.
    origin: String,
    /// UTC receipt clock.
    pub(crate) clock: Arc<dyn Clock>,
    /// Base units per contract, keyed by native symbol.
    sizes: Mutex<HashMap<String, Decimal>>,
}

/// Returns the native contract symbol of `instrument` after checking that it
/// is a MEXC perpetual such as `BTC_USDT`. Others return InvalidRequest.
pub(crate) fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    let well_formed = id.len() <= 32
        && id.split_once('_').is_some_and(|(base, quote)| {
            [base, quote].iter().all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            })
        });
    if instrument.venue() == Venue::Mexc
        && instrument.market_type() == MarketType::Perp
        && well_formed
    {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest("invalid MEXC contract ID"))
    }
}

/// Returns MEXC's interval name and Protobuf `Interval` number for `timeframe`.
fn interval(timeframe: Timeframe) -> Option<(&'static str, i32)> {
    Some(match timeframe {
        Timeframe::Minute => ("Min1", 2),
        Timeframe::FiveMinutes => ("Min5", 3),
        Timeframe::FifteenMinutes => ("Min15", 4),
        Timeframe::ThirtyMinutes => ("Min30", 5),
        Timeframe::Hour => ("Min60", 6),
        Timeframe::FourHours => ("Hour4", 7),
        Timeframe::Day => ("Day1", 9),
        Timeframe::Week => ("Week1", 10),
        Timeframe::Month => ("Month1", 11),
        _ => return None,
    })
}

/// Returns the interval of a validated `series`.
fn series_interval(series: &Series) -> Result<(&'static str, i32), MarketError> {
    interval(series.timeframe).ok_or(MarketError::InvalidRequest(
        "timeframe is not offered by the venue",
    ))
}

impl Mexc {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: MexcEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            rest: Arc::new(Rest {
                http: http::client()?,
                origin: endpoints.rest.trim_end_matches('/').to_owned(),
                clock,
                sizes: Mutex::default(),
            }),
            ws: endpoints.ws,
        })
    }

    /// Pages `window` backwards in requests of at most 2,000 klines.
    async fn fetch(&self, window: HistoryWindow) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        let size = self.rest.contract_size(symbol(&series.instrument)?).await?;
        page_backward(&window, PAGE, |start, end, _bars| {
            self.rest.page(series, size, start, end)
        })
        .await
    }

    /// Subscribes to `sub.kline` for `series` and confirms each bar over REST
    /// once a later bar starts.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        let native = symbol(&series.instrument)?.to_owned();
        let (token, _) = series_interval(&series)?;
        let size = self.rest.contract_size(&native).await?;
        let subscribe = serde_json::json!({
            "method": "sub.kline",
            "param": {"symbol": native, "interval": token},
        })
        .to_string();
        let mut frames = ws::open_frames(ws::Channel {
            url: self.ws.clone(),
            subscribe: Some(subscribe),
            keepalive: Some((PING, PING_EVERY)),
            idle: IDLE,
        })
        .await?;
        let rest = self.rest.clone();
        Ok(Box::pin(async_stream::try_stream! {
            let mut last: Option<Candle> = None;
            while let Some(frame) = frames.next().await {
                let now = rest.clock.now_ms();
                let Some(update) = parse_frame(&frame?, &series, &native, size, now)? else {
                    continue;
                };
                if let Some(previous) = last.take() {
                    if update.start_ms < previous.start_ms {
                        last = Some(previous);
                        continue;
                    }
                    if update.start_ms > previous.start_ms {
                        yield rest.confirm(&series, size, previous).await?;
                    }
                }
                last = Some(update.clone());
                yield update;
            }
        }))
    }
}

impl Rest {
    /// Returns the base units per contract of perpetual `native`, loading
    /// them once from the contract detail endpoint.
    pub(crate) async fn contract_size(&self, native: &str) -> Result<Decimal, MarketError> {
        if let Some(size) = self
            .sizes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(native)
        {
            return Ok(*size);
        }
        let url = format!("{}/api/v1/contract/detail", self.origin);
        let request = self.http.get(url).query(&[("symbol", native)]);
        let reply = http::send(request, MAX_DETAIL_BYTES).await?;
        let size = parse_detail(reply.status, &reply.body, native)?;
        self.sizes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(native.to_owned(), size);
        Ok(size)
    }

    /// Requests the klines of `series` opening in `[start, end)` and scales
    /// their volume by `size`.
    async fn page(
        &self,
        series: &Series,
        size: Decimal,
        start: u64,
        end: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let url = format!(
            "{}/api/v1/contract/kline/{}",
            self.origin,
            symbol(&series.instrument)?
        );
        let request = self.http.get(url).query(&[
            ("interval", series_interval(series)?.0.to_owned()),
            ("start", (start / 1_000).to_string()),
            ("end", ((end - 1) / 1_000).to_string()),
        ]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let mut candles =
            parse_klines(reply.status, &reply.body, series, size, self.clock.now_ms())?;
        candles.retain(|candle| candle.start_ms >= start && candle.start_ms < end);
        Ok(candles)
    }

    /// Returns the closed `previous` bar as final, with the REST kline's
    /// values when MEXC returns one and the last pushed values otherwise.
    async fn confirm(
        &self,
        series: &Series,
        size: Decimal,
        previous: Candle,
    ) -> Result<Candle, MarketError> {
        let rows = self
            .page(series, size, previous.start_ms, previous.end_ms)
            .await?;
        let closed = rows
            .into_iter()
            .find(|row| row.start_ms == previous.start_ms)
            .unwrap_or(previous);
        Ok(Candle {
            is_final: true,
            ..closed
        })
    }
}

impl MarketDataPort for Mexc {
    /// Serves USDT perpetual contracts at the verified kline intervals.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        symbol(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: PAGE,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Reports live REST provenance for MEXC history.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, REST)
    }

    /// Returns candle history for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(self.fetch(window))
    }

    /// Opens and returns the Protobuf kline stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }
}

/// Common contract API envelope.
#[derive(Deserialize)]
struct Reply {
    /// Whether MEXC served the request.
    success: bool,
    /// Zero on success, otherwise a MEXC error code.
    code: i64,
    /// Result payload, absent on failure.
    data: Option<Value>,
}

/// Returns the data of a contract API reply with HTTP `status` and `body`.
/// Code 510 returns RateLimited, codes 1001 and 1002 InvalidRequest, and
/// other failures or malformed bodies Unavailable.
fn reply_data(status: u16, body: &[u8]) -> Result<Value, MarketError> {
    let reply: Reply = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    match reply.code {
        0 if reply.success && status == 200 => reply.data.ok_or(MarketError::Unavailable),
        TOO_FREQUENT => Err(MarketError::RateLimited),
        code if UNKNOWN_CONTRACT.contains(&code) => Err(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        )),
        _ => Err(MarketError::Unavailable),
    }
}

/// Contract metadata used by the adapter.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Detail {
    /// Native contract symbol.
    symbol: String,
    /// Base units per contract.
    contract_size: Number,
    /// 1 for a perpetual, 2 for a delivery contract.
    future_type: Option<i64>,
}

/// Returns the positive contract size of perpetual `native` from a detail
/// reply with HTTP `status` and `body`. The data may be one object or a list.
/// A delivery contract or a missing symbol returns InvalidRequest.
pub(crate) fn parse_detail(status: u16, body: &[u8], native: &str) -> Result<Decimal, MarketError> {
    let rows: Vec<Detail> = match reply_data(status, body)? {
        Value::Array(rows) => {
            serde_json::from_value(Value::Array(rows)).map_err(|_| MarketError::Unavailable)?
        }
        row => vec![serde_json::from_value(row).map_err(|_| MarketError::Unavailable)?],
    };
    let detail =
        rows.into_iter()
            .find(|row| row.symbol == native)
            .ok_or(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ))?;
    if detail.future_type.unwrap_or(PERPETUAL) != PERPETUAL {
        return Err(MarketError::InvalidRequest(
            "MEXC contract is not a perpetual",
        ));
    }
    let size = number_decimal(&detail.contract_size)?;
    if size <= Decimal::ZERO {
        return Err(MarketError::Unavailable);
    }
    Ok(size)
}

/// Column-oriented kline payload; every column has one entry per bar.
#[derive(Deserialize)]
struct KlineColumns {
    /// Bar starts in epoch seconds.
    time: Vec<u64>,
    /// Opening prices.
    open: Vec<Number>,
    /// Closing or latest prices.
    close: Vec<Number>,
    /// Highest prices.
    high: Vec<Number>,
    /// Lowest prices.
    low: Vec<Number>,
    /// Volumes in contracts.
    vol: Vec<Number>,
    /// Quote turnover.
    amount: Vec<Number>,
}

/// Parses a kline reply with HTTP `status` and `body` for `series`, scaling
/// contract volume by `size`, at receipt time `now_ms`. Envelope failures map
/// as `reply_data` does; ragged columns or malformed values return
/// Unavailable. Rows come back in MEXC's ascending order.
pub(crate) fn parse_klines(
    status: u16,
    body: &[u8],
    series: &Series,
    size: Decimal,
    now_ms: u64,
) -> Result<Vec<Candle>, MarketError> {
    let columns: KlineColumns =
        serde_json::from_value(reply_data(status, body)?).map_err(|_| MarketError::Unavailable)?;
    let rows = columns.time.len();
    if [
        &columns.open,
        &columns.close,
        &columns.high,
        &columns.low,
        &columns.vol,
        &columns.amount,
    ]
    .iter()
    .any(|column| column.len() != rows)
    {
        return Err(MarketError::Unavailable);
    }
    (0..rows)
        .map(|row| {
            let start_ms = columns.time[row]
                .checked_mul(1_000)
                .ok_or(MarketError::Unavailable)?;
            let end_ms = series
                .timeframe
                .end_of(start_ms)
                .ok_or(MarketError::Unavailable)?;
            candle(
                series,
                Ohlcv {
                    start_ms,
                    end_ms: None,
                    open: number_decimal(&columns.open[row])?,
                    high: number_decimal(&columns.high[row])?,
                    low: number_decimal(&columns.low[row])?,
                    close: number_decimal(&columns.close[row])?,
                    base_volume: scale(number_decimal(&columns.vol[row])?, size)?,
                    quote_turnover: Some(number_decimal(&columns.amount[row])?),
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
        })
        .collect()
}

/// Converts `contracts` to base units with contract `size`, rejecting overflow.
pub(crate) fn scale(contracts: Decimal, size: Decimal) -> Result<Decimal, MarketError> {
    contracts
        .checked_mul(size)
        .map(|base| base.normalize())
        .ok_or(MarketError::Unavailable)
}

/// Binary push envelope from the official `ContractWrapper.proto`. Only the
/// kline member of the `data` oneof is transcribed; prost skips other members
/// as unknown fields.
#[derive(Clone, PartialEq, prost::Message)]
struct ContractWrapper {
    /// Contract symbol.
    #[prost(string, tag = "1")]
    symbol: String,
    /// Push channel, such as `push.kline`.
    #[prost(string, tag = "2")]
    channel: String,
    /// Push time in epoch milliseconds.
    #[prost(int64, tag = "3")]
    ts: i64,
    /// Channel payload.
    #[prost(oneof = "Payload", tags = "2101")]
    data: Option<Payload>,
}

/// The transcribed member of `ContractWrapper.data`.
#[derive(Clone, PartialEq, prost::Oneof)]
enum Payload {
    /// Kline update, field `wsKline`.
    #[prost(message, tag = "2101")]
    WsKline(WsKLine),
}

/// Kline update from the official `WsKLine.proto`.
#[derive(Clone, PartialEq, prost::Message)]
struct WsKLine {
    /// Contract symbol.
    #[prost(string, tag = "1")]
    symbol: String,
    /// `Interval` enum number from `QuotationEnums.proto`.
    #[prost(int32, tag = "2")]
    interval: i32,
    /// Bar start in epoch seconds.
    #[prost(int64, tag = "3")]
    t: i64,
    /// Opening price.
    #[prost(string, tag = "4")]
    o: String,
    /// Latest or closing price.
    #[prost(string, tag = "5")]
    c: String,
    /// Highest price.
    #[prost(string, tag = "6")]
    h: String,
    /// Lowest price.
    #[prost(string, tag = "7")]
    l: String,
    /// Quote turnover.
    #[prost(string, tag = "8")]
    a: String,
    /// Volume in contracts.
    #[prost(string, tag = "9")]
    q: String,
}

/// JSON control frame or legacy JSON push.
#[derive(Deserialize)]
struct TextFrame {
    /// Channel such as `rs.sub.kline`, `rs.error`, `pong` or `push.kline`.
    channel: Option<String>,
    /// Contract symbol of a push.
    symbol: Option<String>,
    /// Push time in epoch milliseconds.
    ts: Option<u64>,
    /// Acknowledgement text or push payload.
    data: Option<Value>,
}

/// Kline values common to both push formats.
struct Kline {
    /// Bar start in epoch seconds.
    start_s: u64,
    /// Opening price.
    open: Decimal,
    /// Highest price.
    high: Decimal,
    /// Lowest price.
    low: Decimal,
    /// Latest or closing price.
    close: Decimal,
    /// Volume in contracts.
    contracts: Decimal,
    /// Quote turnover.
    turnover: Decimal,
    /// Push time in epoch milliseconds.
    event_ts_ms: Option<u64>,
}

/// Parses one WebSocket `frame` for `series` on contract `native`, scaling
/// volume by `size`, at receipt time `now_ms`. Acknowledgements, pongs and
/// pushes for other channels, symbols or intervals return None; a rejected
/// subscription, an `rs.error` or a malformed push returns Unavailable.
/// Pushed bars are always forming because MEXC never flags closure.
pub(crate) fn parse_frame(
    frame: &Frame,
    series: &Series,
    native: &str,
    size: Decimal,
    now_ms: u64,
) -> Result<Option<Candle>, MarketError> {
    let (token, number) = series_interval(series)?;
    let kline = match frame {
        Frame::Text(text) => parse_text(text.as_bytes(), native, token)?,
        Frame::Binary(bytes) if bytes.first() == Some(&b'{') => parse_text(bytes, native, token)?,
        Frame::Binary(bytes) => parse_binary(bytes, native, number)?,
    };
    let Some(kline) = kline else {
        return Ok(None);
    };
    let start_ms = kline
        .start_s
        .checked_mul(1_000)
        .ok_or(MarketError::Unavailable)?;
    candle(
        series,
        Ohlcv {
            start_ms,
            end_ms: None,
            open: kline.open,
            high: kline.high,
            low: kline.low,
            close: kline.close,
            base_volume: scale(kline.contracts, size)?,
            quote_turnover: Some(kline.turnover),
            trade_count: None,
        },
        Receipt {
            source: WS,
            feed_state: FeedState::Live,
            received_at_ms: now_ms,
            event_ts_ms: kline.event_ts_ms,
            is_final: false,
        },
    )
    .map(Some)
}

/// Decodes a binary `ContractWrapper` push for contract `native` and
/// Protobuf interval `number`.
fn parse_binary(bytes: &[u8], native: &str, number: i32) -> Result<Option<Kline>, MarketError> {
    let wrapper = ContractWrapper::decode(bytes).map_err(|_| MarketError::Unavailable)?;
    if wrapper.channel != "push.kline" || wrapper.symbol != native {
        return Ok(None);
    }
    let Some(Payload::WsKline(bar)) = wrapper.data else {
        return Err(MarketError::Unavailable);
    };
    if bar.interval != number || bar.symbol != native {
        return Ok(None);
    }
    Ok(Some(Kline {
        start_s: u64::try_from(bar.t).map_err(|_| MarketError::Unavailable)?,
        open: exact_decimal(&bar.o)?,
        high: exact_decimal(&bar.h)?,
        low: exact_decimal(&bar.l)?,
        close: exact_decimal(&bar.c)?,
        contracts: exact_decimal(&bar.q)?,
        turnover: exact_decimal(&bar.a)?,
        event_ts_ms: u64::try_from(wrapper.ts).ok().filter(|ts| *ts > 0),
    }))
}

/// Parses a JSON text frame for contract `native` and interval `token`.
fn parse_text(raw: &[u8], native: &str, token: &str) -> Result<Option<Kline>, MarketError> {
    let frame: TextFrame = serde_json::from_slice(raw).map_err(|_| MarketError::Unavailable)?;
    match frame.channel.as_deref() {
        Some("rs.error") => return Err(MarketError::Unavailable),
        Some("rs.sub.kline") if frame.data.as_ref().and_then(Value::as_str) != Some("success") => {
            return Err(MarketError::Unavailable);
        }
        Some("push.kline") => {}
        _ => return Ok(None),
    }
    if frame
        .symbol
        .as_deref()
        .is_some_and(|symbol| symbol != native)
    {
        return Ok(None);
    }
    let data = frame.data.ok_or(MarketError::Unavailable)?;
    if data.get("interval").and_then(Value::as_str) != Some(token) {
        return Ok(None);
    }
    let field = |name: &str| value_decimal(data.get(name));
    Ok(Some(Kline {
        start_s: data
            .get("t")
            .and_then(Value::as_u64)
            .ok_or(MarketError::Unavailable)?,
        open: field("o")?,
        high: field("h")?,
        low: field("l")?,
        close: field("c")?,
        contracts: field("q")?,
        turnover: field("a")?,
        event_ts_ms: frame.ts,
    }))
}

/// Parses a JSON number or decimal string `value` exactly.
pub(crate) fn value_decimal(value: Option<&Value>) -> Result<Decimal, MarketError> {
    match value {
        Some(Value::Number(number)) => number_decimal(number),
        Some(Value::String(text)) => exact_decimal(text),
        _ => Err(MarketError::Unavailable),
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

    /// Accepts the Market service's MEXC perpetual IDs and rejects others.
    #[test]
    fn resolves_contracts_and_intervals() {
        assert_eq!(
            symbol(&"mexc:perp:BTC_USDT".parse().unwrap()).unwrap(),
            "BTC_USDT"
        );
        for rejected in [
            "mexc:spot:BTC_USDT",
            "mexc:perp:BTCUSDT",
            "mexc:perp:btc_usdt",
            "mexc:perp:_USDT",
            "bybit:perp:BTC_USDT",
        ] {
            assert!(matches!(
                symbol(&rejected.parse().unwrap()),
                Err(MarketError::InvalidRequest(_))
            ));
        }
        assert_eq!(interval(Timeframe::Hour), Some(("Min60", 6)));
        assert_eq!(interval(Timeframe::Month), Some(("Month1", 11)));
        assert!(interval(Timeframe::EightHours).is_none());
        assert!(interval(Timeframe::ThreeMinutes).is_none());
    }

    /// Checks the transcribed messages against the vendored official files.
    #[test]
    fn transcription_matches_vendored_protos() {
        let wrapper = include_str!("../proto/mexc/ContractWrapper.proto");
        for line in [
            "message ContractWrapper {",
            "string symbol = 1;",
            "string channel = 2;",
            "int64 ts = 3;",
            "WsKLine wsKline = 2101;",
        ] {
            assert!(wrapper.contains(line), "{line}");
        }
        let kline = include_str!("../proto/mexc/WsKLine.proto");
        for line in [
            "string symbol = 1;",
            "Interval interval = 2;",
            "int64 t = 3;",
            "string o = 4;",
            "string c = 5;",
            "string h = 6;",
            "string l = 7;",
            "string a = 8;",
            "string q = 9;",
        ] {
            assert!(kline.contains(line), "{line}");
        }
        let enums = include_str!("../proto/mexc/QuotationEnums.proto");
        for timeframe in TIMEFRAMES {
            let (name, number) = interval(*timeframe).unwrap();
            assert!(enums.contains(&format!("{name} = {number};")), "{name}");
        }
    }

    /// Reads the contract size of a perpetual and maps detail failures.
    #[test]
    fn parses_contract_detail() {
        let body = include_bytes!("../fixtures/mexc/detail_btc_usdt.json");
        assert_eq!(
            parse_detail(200, body, "BTC_USDT").unwrap().to_string(),
            "0.0001"
        );
        let listed = br#"{"success":true,"code":0,"data":[{"symbol":"ETH_USDT","contractSize":0.01,"futureType":1}]}"#;
        assert_eq!(
            parse_detail(200, listed, "ETH_USDT").unwrap().to_string(),
            "0.01"
        );
        for (body, invalid) in [
            (&listed[..], true),
            (
                br#"{"success":true,"code":0,"data":{"symbol":"BTC_USDT","contractSize":1,"futureType":2}}"#,
                true,
            ),
            (
                br#"{"success":false,"code":1001,"message":"contract not exists"}"#,
                true,
            ),
            (
                br#"{"success":true,"code":0,"data":{"symbol":"BTC_USDT","contractSize":0}}"#,
                false,
            ),
        ] {
            let result = parse_detail(200, body, "BTC_USDT");
            if invalid {
                assert!(matches!(result, Err(MarketError::InvalidRequest(_))));
            } else {
                assert!(matches!(result, Err(MarketError::Unavailable)));
            }
        }
    }

    /// Parses the captured five-minute and monthly klines exactly.
    #[test]
    fn parses_rest_fixtures() {
        let size = Decimal::new(1, 4);
        let body = include_bytes!("../fixtures/mexc/kline_min5.json");
        let five = series("mexc:perp:BTC_USDT", Timeframe::FiveMinutes);
        let candles = parse_klines(200, body, &five, size, 1_795_277_500_000).unwrap();
        assert_eq!(candles.len(), 3);
        assert_eq!(candles[0].start_ms, 1_795_276_800_000);
        assert_eq!(candles[0].open.to_string(), "59910.3");
        assert_eq!(candles[0].base_volume.to_string(), "71.7503");
        assert_eq!(
            candles[0].quote_turnover.unwrap().to_string(),
            "4297068.78613"
        );
        assert_eq!(candles[1].high.to_string(), "59900");
        assert!(candles[1].is_final);
        assert!(!candles[2].is_final);
        assert_eq!(candles[2].source.to_string(), "mexc.rest");
        assert_eq!(candles[2].instrument_id.to_string(), "mexc:perp:BTC_USDT");
        let monthly = include_bytes!("../fixtures/mexc/kline_month1.json");
        let month = series("mexc:perp:BTC_USDT", Timeframe::Month);
        let candles = parse_klines(200, monthly, &month, size, 1_795_277_500_000).unwrap();
        assert_eq!(candles.len(), 8);
        assert_eq!(candles[1].start_ms, 1_777_593_600_000);
        assert_eq!(candles[1].end_ms, 1_780_272_000_000);
        assert_eq!(candles[0].base_volume.to_string(), "2850776.2692");
    }

    /// Maps throttles and unknown contracts and rejects malformed columns.
    #[test]
    fn maps_rest_failures() {
        let one = series("mexc:perp:BTC_USDT", Timeframe::Minute);
        let size = Decimal::ONE;
        let busy = br#"{"success":false,"code":510,"message":"Requests are too frequent"}"#;
        assert!(matches!(
            parse_klines(200, busy, &one, size, 0),
            Err(MarketError::RateLimited)
        ));
        let unknown = br#"{"success":false,"code":1001,"message":"Contract does not exist"}"#;
        assert!(matches!(
            parse_klines(200, unknown, &one, size, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        let empty = br#"{"success":true,"code":0,"data":{"time":[],"open":[],"close":[],"high":[],"low":[],"vol":[],"amount":[]}}"#;
        assert!(parse_klines(200, empty, &one, size, 0).unwrap().is_empty());
        for malformed in [
            &br#"{"success":true,"code":0,"data":{"time":[60],"open":[1],"close":[1],"high":[1],"low":[1],"vol":[1],"amount":[]}}"#[..],
            br#"{"success":true,"code":0,"data":{"time":[61],"open":[1],"close":[1],"high":[1],"low":[1],"vol":[1],"amount":[1]}}"#,
            br#"{"success":true,"code":0,"data":{"time":[60],"open":[1],"close":[1],"high":[1],"low":[1],"vol":[-1],"amount":[1]}}"#,
            br#"{"success":true,"code":0,"data":{"time":[60],"open":["x"],"close":[1],"high":[1],"low":[1],"vol":[1],"amount":[1]}}"#,
            br#"{"success":false,"code":9999}"#,
            b"<html>",
        ] {
            assert!(matches!(
                parse_klines(200, malformed, &one, size, 0),
                Err(MarketError::Unavailable)
            ));
        }
    }

    /// Decodes the captured Protobuf pushes and ignores control frames.
    #[test]
    fn parses_protobuf_fixture() {
        let one = series("mexc:perp:BTC_USDT", Timeframe::Minute);
        let size = Decimal::new(1, 4);
        let ack =
            Frame::Text(r#"{"channel":"rs.sub.kline","data":"success","ts":1795427297975}"#.into());
        assert!(
            parse_frame(&ack, &one, "BTC_USDT", size, 0)
                .unwrap()
                .is_none()
        );
        let pong = Frame::Text(r#"{"channel":"pong","data":1795427297975}"#.into());
        assert!(
            parse_frame(&pong, &one, "BTC_USDT", size, 0)
                .unwrap()
                .is_none()
        );
        let push = Frame::Binary(include_bytes!("../fixtures/mexc/ws_kline_1m_push1.bin").to_vec());
        let bar = parse_frame(&push, &one, "BTC_USDT", size, 1_795_427_300_000)
            .unwrap()
            .unwrap();
        assert_eq!(bar.start_ms % 60_000, 0);
        assert_eq!(bar.open.to_string(), "61459.8");
        assert_eq!(bar.close.to_string(), "61443.9");
        assert_eq!(bar.quote_turnover.unwrap().to_string(), "173418.63077");
        assert_eq!(bar.base_volume.to_string(), "2.8219");
        assert!(!bar.is_final);
        assert_eq!(bar.source.to_string(), "mexc.ws");
        assert!(bar.event_ts_ms.is_some());
        let later =
            Frame::Binary(include_bytes!("../fixtures/mexc/ws_kline_1m_push2.bin").to_vec());
        let update = parse_frame(&later, &one, "BTC_USDT", size, 1_795_427_300_000)
            .unwrap()
            .unwrap();
        assert_eq!(update.start_ms, bar.start_ms);
        assert_eq!(update.base_volume.to_string(), "2.8588");
        assert!(
            parse_frame(&push, &one, "ETH_USDT", size, 0)
                .unwrap()
                .is_none()
        );
        let five = series("mexc:perp:BTC_USDT", Timeframe::FiveMinutes);
        assert!(
            parse_frame(&push, &five, "BTC_USDT", size, 0)
                .unwrap()
                .is_none()
        );
        assert!(parse_frame(&Frame::Binary(vec![0xff, 0x01]), &one, "BTC_USDT", size, 0).is_err());
        let error = Frame::Text(r#"{"channel":"rs.error","data":"invalid symbol"}"#.into());
        assert!(parse_frame(&error, &one, "BTC_USDT", size, 0).is_err());
    }

    /// Parses the legacy JSON push captured before MEXC retired it.
    #[test]
    fn parses_legacy_json_push() {
        let fixture: Value =
            serde_json::from_str(include_str!("../fixtures/mexc/ws_kline_1m.json")).unwrap();
        let frames = fixture["frames"].as_array().unwrap();
        let one = series("mexc:perp:BTC_USDT", Timeframe::Minute);
        let size = Decimal::new(1, 4);
        let text = |index: usize| Frame::Text(frames[index].as_str().unwrap().to_owned());
        assert!(
            parse_frame(&text(0), &one, "BTC_USDT", size, 0)
                .unwrap()
                .is_none()
        );
        let bar = parse_frame(&text(1), &one, "BTC_USDT", size, 0)
            .unwrap()
            .unwrap();
        assert_eq!(bar.start_ms, 1_795_277_340_000);
        assert_eq!(bar.low.to_string(), "59800");
        assert_eq!(bar.base_volume.to_string(), "2.1089");
        assert_eq!(bar.event_ts_ms, Some(1_795_277_364_239));
    }
}
