// SPDX-License-Identifier: MIT
//! MEXC futures (contract API) public trades for seconds bars: the
//! `sub.deal` stream, as the Python service reads it.
//!
//! MEXC retired the JSON market-data pushes on 2026-12-01, so the stream
//! runs on the Protobuf WebSocket
//! (`wss://contract.mexc.com/edge?Trans-Protocol=Protobuf`): requests,
//! acks, errors and pongs stay JSON text while pushes are binary
//! `ContractWrapper` messages carrying one `Deal` (field 2005) or a
//! `Deals` batch (2006). The messages below transcribe the official
//! `Deal.proto` (Apache-2.0; the Market service vendors it in
//! `mexc_proto/`), and Protobuf renamed the JSON keys: `t` is the taker
//! side (JSON `T`), `ts` the trade time (JSON `t`), and prices and
//! volumes are decimal strings. ``push.deal`` is reduced by default — one
//! record per period without trade ids (update log 2026-11-11) — so the
//! subscription disables `reduce`; a deal without an id loses its trades
//! as Python's ValueError does.
//!
//! `T` is the taker side (1 buy, 2 sell; 96.7% of 152 trades printed
//! through the matching side of the book), `v` is in contracts scaled by
//! the contract's `contractSize`, and `i` is a unique, increasing
//! (non-contiguous) trade id. The legacy JSON endpoint's `data` is an
//! array or one object and is still parsed. `deals/{symbol}` only returns
//! the latest 100 trades with no time range, so seconds bars come from
//! the stream only and outages are recorded as gaps.
//! [MEXC deal stream](https://www.mexc.com/api-docs/futures/websocket-api/deal)
//! · [MEXC Protobuf integration](https://www.mexc.com/api-docs/futures/websocket-api/protocol-buffers-integration)

use crate::{
    mexc::{Mexc, scale, symbol, value_decimal},
    normalize::exact_decimal,
    ws::{self, Frame},
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Instrument, Venue};
use joseph_market_core::{
    MarketError,
    seconds::{TradeFrame, TradeFrames, TradePort, TradeSupport},
    trades::{AggressorSide, Trade},
};
use prost::Message as _;
use rust_decimal::Decimal;
use serde_json::Value;
use std::time::Duration;

/// Application heartbeat sent on the trade stream and its period; MEXC
/// closes connections silent for a minute.
const HEARTBEAT: (&str, Duration) = (r#"{"method":"ping"}"#, Duration::from_secs(5));
/// Longest silence tolerated on the trade stream.
const IDLE: Duration = Duration::from_secs(30);

/// Reads the epoch milliseconds of `value`, which MEXC sends as a number
/// (and Python's `int` also accepts as text).
fn epoch_ms(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.parse().ok(),
        _ => None,
    }
}

/// Maps the deal taker side: 1 buy, 2 sell, anything else unknown.
fn side_of(value: i64) -> AggressorSide {
    match value {
        1 => AggressorSide::Buy,
        2 => AggressorSide::Sell,
        _ => AggressorSide::Unknown,
    }
}

/// Binary push envelope from the official `ContractWrapper.proto`,
/// carrying the `push.deal` members: one `Deal` (2005) or a `Deals`
/// batch (2006). Prost skips the other oneof members as unknown fields.
#[derive(Clone, PartialEq, prost::Message)]
struct DealWrapper {
    /// Contract symbol, empty when the venue left it unset.
    #[prost(string, tag = "1")]
    symbol: String,
    /// Push channel, such as `push.deal`.
    #[prost(string, tag = "2")]
    channel: String,
    /// Push time in epoch milliseconds.
    #[prost(int64, tag = "3")]
    ts: i64,
    /// Channel payload.
    #[prost(oneof = "DealPayload", tags = "2005, 2006")]
    data: Option<DealPayload>,
}

/// The transcribed members of `ContractWrapper.data`.
#[derive(Clone, PartialEq, prost::Oneof)]
enum DealPayload {
    /// One deal, field `deal`.
    #[prost(message, tag = "2005")]
    Deal(Deal),
    /// A batch of deals, field `deals`.
    #[prost(message, tag = "2006")]
    Deals(Deals),
}

/// One deal from the official `Deal.proto`. Its proto3 `optional` fields
/// keep their presence: a deal without the trade id `i` is a reduced
/// deal, and a deal missing its side, time, price or volume loses its
/// trades as Python's KeyError does.
#[derive(Clone, PartialEq, prost::Message)]
struct Deal {
    /// Trade price (decimal string).
    #[prost(optional, string, tag = "1")]
    p: Option<String>,
    /// Volume in contracts (decimal string).
    #[prost(optional, string, tag = "2")]
    v: Option<String>,
    /// Taker side: 1 buy, 2 sell (JSON `T`).
    #[prost(optional, int32, tag = "3")]
    t: Option<i32>,
    /// Position change: 1 open, 2 close, 3 none (JSON `O`).
    #[prost(optional, int32, tag = "4")]
    o: Option<i32>,
    /// Whether the deal was made with oneself (JSON `M`).
    #[prost(optional, int32, tag = "5")]
    m: Option<i32>,
    /// Trade time in epoch milliseconds (JSON `t`; renamed from `t`,
    /// which collided with the taker side).
    #[prost(optional, int64, tag = "6")]
    ts: Option<i64>,
    /// Trade id, unique and increasing; absent on reduced deals.
    #[prost(optional, int64, tag = "7")]
    i: Option<i64>,
    /// Matching time in epoch milliseconds.
    #[prost(int64, tag = "8")]
    cts: i64,
}

/// A batch of deals.
#[derive(Clone, PartialEq, prost::Message)]
struct Deals {
    /// The deals, in arrival order.
    #[prost(message, repeated, tag = "1")]
    deals: Vec<Deal>,
}

/// Orders deals ascending by time and numeric trade ID, as Python's
/// `parse_deal_frame` does for the newest-first venue rows.
fn sorted(mut keyed: Vec<(u64, i64, Trade)>) -> Vec<Trade> {
    keyed.sort_by_key(|(ts_ms, id, _)| (*ts_ms, *id));
    keyed.into_iter().map(|(_, _, trade)| trade).collect()
}

/// Returns the deal rows of a JSON `push.deal` frame: the `data` array,
/// one wrapped object or none, as Python reads
/// `data if isinstance(data, list) else [data] if data else []` for
/// the shapes the venue sends.
fn deal_rows(data: Option<&Value>) -> Vec<Value> {
    match data {
        Some(Value::Array(rows)) => rows.clone(),
        Some(Value::Object(map)) if !map.is_empty() => vec![Value::Object(map.clone())],
        None | Some(Value::Null) | Some(Value::Object(_)) => Vec::new(),
        Some(other) => vec![other.clone()],
    }
}

/// Converts one JSON deal row to a trade keyed by its numeric trade ID,
/// or None when the row does not parse: a deal without a trade id (a
/// reduced deal), a missing side, time, price or volume, or a volume that
/// overflows the contract scaling.
fn json_trade(row: &Value, size: Decimal, now_ms: u64) -> Option<(u64, i64, Trade)> {
    if !row.is_object() {
        return None;
    }
    let id = match row.get("i")? {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    let key = id.parse().ok()?;
    let ts_ms = epoch_ms(row.get("t"))?;
    let side = match row.get("T")? {
        Value::Number(number) => side_of(number.as_i64()?),
        Value::String(text) => side_of(text.parse().ok()?),
        _ => return None,
    };
    let price = value_decimal(row.get("p")).ok()?;
    let contracts = value_decimal(row.get("v")).ok()?;
    Some((
        ts_ms,
        key,
        Trade {
            trade_id: id,
            ts_ms,
            received_at_ms: now_ms,
            price,
            quantity: scale(contracts, size).ok()?,
            quote_quantity: None,
            side,
            aggregated: false,
        },
    ))
}

/// Converts one Protobuf deal to a trade keyed by its trade ID, or None
/// when the deal does not parse (see [`Deal`]).
fn pb_trade(deal: &Deal, size: Decimal, now_ms: u64) -> Option<(u64, i64, Trade)> {
    let id = deal.i?;
    let ts_ms = u64::try_from(deal.ts?).ok()?;
    let side = match deal.t {
        Some(side) => side_of(i64::from(side)),
        None => return None,
    };
    let price = exact_decimal(deal.p.as_deref()?).ok()?;
    let contracts = exact_decimal(deal.v.as_deref()?).ok()?;
    Some((
        ts_ms,
        id,
        Trade {
            trade_id: id.to_string(),
            ts_ms,
            received_at_ms: now_ms,
            price,
            quantity: scale(contracts, size).ok()?,
            quote_quantity: None,
            side,
            aggregated: false,
        },
    ))
}

/// Parses one JSON text `frame` for contract `native`, scaling deal volume
/// by `size`, at receipt time `now_ms`.
fn parse_text(raw: &[u8], native: &str, size: Decimal, now_ms: u64) -> TradeFrame {
    let Ok(message) = serde_json::from_slice::<Value>(raw) else {
        return TradeFrame::Malformed;
    };
    if !message.is_object() || message.get("channel").and_then(Value::as_str) != Some("push.deal") {
        return TradeFrame::Trades(Vec::new());
    }
    if let Some(symbol) = message.get("symbol")
        && symbol.as_str() != Some(native)
    {
        return TradeFrame::Trades(Vec::new());
    }
    let rows = deal_rows(message.get("data"));
    let mut keyed = Vec::with_capacity(rows.len());
    for row in &rows {
        match json_trade(row, size, now_ms) {
            Some(trade) => keyed.push(trade),
            None => return TradeFrame::Malformed,
        }
    }
    TradeFrame::Trades(sorted(keyed))
}

/// Decodes a binary `ContractWrapper` push for contract `native`, scaling
/// deal volume by `size`, at receipt time `now_ms`.
fn parse_binary(bytes: &[u8], native: &str, size: Decimal, now_ms: u64) -> TradeFrame {
    let Ok(wrapper) = DealWrapper::decode(bytes) else {
        return TradeFrame::Malformed;
    };
    if wrapper.channel != "push.deal" || (!wrapper.symbol.is_empty() && wrapper.symbol != native) {
        return TradeFrame::Trades(Vec::new());
    }
    let deals = match wrapper.data {
        Some(DealPayload::Deal(deal)) => vec![deal],
        Some(DealPayload::Deals(batch)) => batch.deals,
        None => Vec::new(),
    };
    let mut keyed = Vec::with_capacity(deals.len());
    for deal in &deals {
        match pb_trade(deal, size, now_ms) {
            Some(trade) => keyed.push(trade),
            None => return TradeFrame::Malformed,
        }
    }
    TradeFrame::Trades(sorted(keyed))
}

/// Parses one WebSocket `frame` for contract `native`, scaling deal volume
/// by `size`, at receipt time `now_ms`. Acknowledgements, pongs, errors
/// and pushes for other channels or symbols carry no trades; a deal frame
/// that does not parse — including a reduced deal without a trade id —
/// returns Malformed, losing its trades as Python's ValueError does.
pub(crate) fn parse_frame(frame: &Frame, native: &str, size: Decimal, now_ms: u64) -> TradeFrame {
    match frame {
        Frame::Text(text) => parse_text(text.as_bytes(), native, size, now_ms),
        // No Protobuf push starts with "{": as a first byte it would be a
        // group tag the wrapper does not have.
        Frame::Binary(bytes) if bytes.first() == Some(&b'{') => {
            parse_text(bytes, native, size, now_ms)
        }
        Frame::Binary(bytes) => parse_binary(bytes, native, size, now_ms),
    }
}

impl TradePort for Mexc {
    /// Builds seconds bars of perpetual contracts from the live deal
    /// stream only: the deals endpoint has no time range and no public
    /// trade archive exists, so seconds history exists only where the
    /// engine recorded the stream and outages are gaps.
    fn trade_support(&self, instrument: &Instrument) -> Option<TradeSupport> {
        symbol(instrument).ok()?;
        Some(TradeSupport {
            venue: Venue::Mexc,
            history: false,
            max_pages: 0,
            replays_recent: false,
            buy_volume_method: None,
        })
    }

    /// Opens the `sub.deal` stream of `instrument`'s contract with every
    /// trade: the venue reduces Protobuf deals to one record per period
    /// without trade ids unless `reduce` is disabled (update log
    /// 2026-11-11), and the JSON endpoint accepts the parameter and
    /// pushes every trade anyway.
    fn connect_trades(
        &self,
        instrument: &Instrument,
    ) -> BoxFuture<'_, Result<TradeFrames, MarketError>> {
        let resolved = symbol(instrument).map(str::to_owned);
        Box::pin(async move {
            let native = resolved?;
            let size = self.rest.contract_size(&native).await?;
            let subscribe = serde_json::json!({
                "method": "sub.deal",
                "param": {"symbol": native, "reduce": false},
            })
            .to_string();
            let frames = ws::open_frames(ws::Channel {
                url: self.ws.clone(),
                subscribe: Some(subscribe),
                keepalive: Some(HEARTBEAT),
                idle: IDLE,
            })
            .await?;
            let clock = self.rest.clock.clone();
            let trades: TradeFrames = Box::pin(frames.map(move |frame| {
                frame.map(|frame| parse_frame(&frame, &native, size, clock.now_ms()))
            }));
            Ok(trades)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mexc::{Mexc, MexcEndpoints};
    use joseph_market_core::Clock;
    use serde_json::json;
    use std::sync::{Arc, atomic::AtomicU64, atomic::Ordering};

    /// 2026-11-22, when Joseph captured the JSON deal stream, and
    /// 2026-11-23 for the Protobuf one.
    const CAPTURE_MS: u64 = 1_795_427_300_000;

    /// Base units per BTC contract, as `detail_btc_usdt.json` publishes.
    fn size() -> Decimal {
        Decimal::new(1, 4)
    }

    /// Fixed test clock.
    struct FixedClock(AtomicU64);

    impl Clock for FixedClock {
        /// Returns the fixed scenario time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Builds a MEXC adapter at `now_ms`.
    fn adapter(now_ms: u64) -> Mexc {
        Mexc::new(
            MexcEndpoints::default(),
            Arc::new(FixedClock(AtomicU64::new(now_ms))),
        )
        .unwrap()
    }

    /// Returns the BTC perpetual of the captures.
    fn btc_usdt() -> Instrument {
        "mexc:perp:BTC_USDT".parse().unwrap()
    }

    /// Reads the capture's JSON frames.
    fn json_capture() -> (Vec<String>, Vec<String>) {
        let capture: Value =
            serde_json::from_str(include_str!("../fixtures/mexc/ws_deal.json")).unwrap();
        let frames = |key: &str| {
            capture[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|frame| frame.as_str().unwrap().to_owned())
                .collect()
        };
        (frames("frames"), frames("object_frames"))
    }

    /// Replays the captured JSON stream: acks carry no trades, `T` 1/2 is
    /// buy/sell, `v` contracts become base units and single-object data
    /// wraps like Python reads it.
    #[test]
    fn parses_json_deal_frames() {
        let (frames, object_frames) = json_capture();
        for ack in [
            r#"{"channel":"rs.sub.deal","data":"success","ts":1}"#.to_owned(),
            r#"{"channel":"pong","data":1}"#.to_owned(),
            r#"{"channel":"rs.error","data":"invalid symbol"}"#.to_owned(),
        ] {
            let frame = Frame::Text(ack.clone());
            assert!(
                matches!(
                    parse_frame(&frame, "BTC_USDT", size(), 0),
                    TradeFrame::Trades(empty) if empty.is_empty()
                ),
                "{ack}"
            );
        }
        let TradeFrame::Trades(first) =
            parse_frame(&Frame::Text(frames[1].clone()), "BTC_USDT", size(), 1)
        else {
            panic!("deal frame");
        };
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].trade_id, "17122915085");
        assert_eq!(first[0].ts_ms, 1_795_348_524_889);
        assert_eq!(first[0].price.to_string(), "61056");
        assert_eq!(first[0].quantity.to_string(), "0.0429");
        assert_eq!(first[0].side, AggressorSide::Sell);
        assert_eq!(first[0].received_at_ms, 1);
        // The last frame carries two rows newest first: they parse
        // ascending by time and trade ID.
        let TradeFrame::Trades(multi) = parse_frame(
            &Frame::Text(frames[frames.len() - 1].clone()),
            "BTC_USDT",
            size(),
            1,
        ) else {
            panic!("multi frame");
        };
        assert_eq!(
            multi
                .iter()
                .map(|trade| trade.trade_id.as_str())
                .collect::<Vec<_>>(),
            ["17122921602", "17122921604"]
        );
        assert!(multi[0].ts_ms < multi[1].ts_ms);
        // A single object is the frame's one deal.
        let TradeFrame::Trades(single) = parse_frame(
            &Frame::Text(object_frames[1].clone()),
            "BTC_USDT",
            size(),
            1,
        ) else {
            panic!("object frame");
        };
        assert_eq!(single[0].trade_id, "17122921512");
        assert_eq!(single[0].quantity.to_string(), "0.0042");
        assert_eq!(single[0].side, AggressorSide::Buy);
        // Other symbols carry no trades for this contract.
        assert!(matches!(
            parse_frame(&Frame::Text(frames[1].clone()), "ETH_USDT", size(), 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
    }

    /// Flags deals without a trade id or side and other broken rows.
    #[test]
    fn rejects_broken_json_deals() {
        let frame = |data: Value| {
            Frame::Text(
                serde_json::to_string(&json!({
                    "symbol": "BTC_USDT", "channel": "push.deal", "data": data,
                }))
                .unwrap(),
            )
        };
        let deal = json!({"p": 1, "v": 1, "T": 1, "t": 1, "i": "7"});
        // A reduced deal arrives without its trade id.
        let mut reduced = deal.clone();
        reduced.as_object_mut().unwrap().remove("i");
        assert!(matches!(
            parse_frame(&frame(json!([reduced])), "BTC_USDT", size(), 0),
            TradeFrame::Malformed
        ));
        let mut sideless = deal.clone();
        sideless.as_object_mut().unwrap().remove("T");
        assert!(matches!(
            parse_frame(&frame(json!([sideless])), "BTC_USDT", size(), 0),
            TradeFrame::Malformed
        ));
        for broken in [
            frame(json!([deal, json!({"p": 1, "v": 1, "T": 1, "t": 1})])),
            frame(json!("7")),
            frame(json!([{"p": "x", "v": 1, "T": 1, "t": 1, "i": "7"}])),
            frame(json!([{"p": 1, "v": 1, "T": 1, "t": "abc", "i": "7"}])),
            frame(json!([{"p": 1, "v": 1, "T": 9, "t": 1, "i": "x"}])),
        ] {
            assert!(matches!(
                parse_frame(&broken, "BTC_USDT", size(), 0),
                TradeFrame::Malformed
            ));
        }
        // T 9 parses as an unknown side, not a malformed frame.
        let TradeFrame::Trades(unknown) = parse_frame(
            &frame(json!([{"p": 1, "v": 1, "T": 9, "t": 1, "i": "7"}])),
            "BTC_USDT",
            size(),
            0,
        ) else {
            panic!("unknown side");
        };
        assert_eq!(unknown[0].side, AggressorSide::Unknown);
        // Missing, null or empty data carries no trades.
        for data in [Value::Null, json!({})] {
            assert!(matches!(
                parse_frame(
                    &Frame::Text(
                        serde_json::to_string(&json!({
                            "symbol": "BTC_USDT", "channel": "push.deal", "data": data,
                        }))
                        .unwrap()
                    ),
                    "BTC_USDT",
                    size(),
                    0
                ),
                TradeFrame::Trades(empty) if empty.is_empty()
            ));
        }
        // Garbage bytes are not a decodable push.
        assert!(matches!(
            parse_frame(&Frame::Binary(vec![0xff, 0x01]), "BTC_USDT", size(), 0),
            TradeFrame::Malformed
        ));
    }

    /// Decodes the captured Protobuf pushes: decimal-string prices and
    /// volumes, the renamed side and time fields, and reduced deals
    /// without a trade id.
    #[test]
    fn decodes_protobuf_deal_frames() {
        let push1 = Frame::Binary(include_bytes!("../fixtures/mexc/ws_deal_push1.bin").to_vec());
        let TradeFrame::Trades(first) = parse_frame(&push1, "BTC_USDT", size(), 9) else {
            panic!("protobuf push");
        };
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].trade_id, "17133941459");
        assert_eq!(first[0].ts_ms, 1_795_427_295_236);
        assert_eq!(first[0].price.to_string(), "61450.2");
        assert_eq!(first[0].quantity.to_string(), "0.0012");
        assert_eq!(first[0].side, AggressorSide::Buy);
        assert_eq!(first[0].received_at_ms, 9);
        let push2 = Frame::Binary(include_bytes!("../fixtures/mexc/ws_deal_push2.bin").to_vec());
        let TradeFrame::Trades(second) = parse_frame(&push2, "BTC_USDT", size(), 9) else {
            panic!("protobuf push");
        };
        assert_eq!(second[0].price.to_string(), "61456.7");
        assert_eq!(second[0].quantity.to_string(), "0.001");
        assert_eq!(second[0].side, AggressorSide::Sell);
        // A reduced deal arrives without a trade id and loses its trades.
        let reduced1 =
            Frame::Binary(include_bytes!("../fixtures/mexc/ws_deal_reduced1.bin").to_vec());
        let reduced2 =
            Frame::Binary(include_bytes!("../fixtures/mexc/ws_deal_reduced2.bin").to_vec());
        for frame in [reduced1, reduced2] {
            assert!(matches!(
                parse_frame(&frame, "BTC_USDT", size(), 0),
                TradeFrame::Malformed
            ));
        }
        assert!(matches!(
            parse_frame(&push1, "ETH_USDT", size(), 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        // A binary frame that starts like JSON is parsed as text.
        let json_binary = Frame::Binary(
            serde_json::to_string(&json!({
                "symbol": "BTC_USDT",
                "channel": "push.deal",
                "data": [{"p": 1, "v": 2, "T": 1, "t": 5, "i": "9"}],
            }))
            .unwrap()
            .into_bytes(),
        );
        let TradeFrame::Trades(trades) = parse_frame(&json_binary, "BTC_USDT", size(), 0) else {
            panic!("json binary");
        };
        assert_eq!(trades[0].trade_id, "9");
        assert_eq!(trades[0].quantity.to_string(), "0.0002");
    }

    /// Encodes a deal wrapper into one Protobuf push frame.
    fn pb_frame(wrapper: &DealWrapper) -> Frame {
        use prost::Message as _;
        let mut bytes = Vec::new();
        wrapper.encode(&mut bytes).expect("encodes");
        Frame::Binary(bytes)
    }

    /// Decodes every captured Protobuf push: each carries one deal whose
    /// trade IDs ascend across the capture and whose taker sides cover
    /// buy and sell, as Python's
    /// `test_captured_deal_pushes_decode_to_the_json_layout` pins.
    #[test]
    fn decodes_the_whole_protobuf_capture() {
        let pushes = [
            Frame::Binary(include_bytes!("../fixtures/mexc/ws_deal_push1.bin").to_vec()),
            Frame::Binary(include_bytes!("../fixtures/mexc/ws_deal_push2.bin").to_vec()),
            Frame::Binary(include_bytes!("../fixtures/mexc/ws_deal_push3.bin").to_vec()),
            Frame::Binary(include_bytes!("../fixtures/mexc/ws_deal_push4.bin").to_vec()),
        ];
        let mut parsed = Vec::with_capacity(pushes.len());
        for push in &pushes {
            let TradeFrame::Trades(trades) = parse_frame(push, "BTC_USDT", size(), CAPTURE_MS)
            else {
                panic!("deal push");
            };
            assert_eq!(trades.len(), 1);
            parsed.push(trades);
        }
        let ids: Vec<i64> = parsed
            .iter()
            .map(|trades| trades[0].trade_id.parse().unwrap())
            .collect();
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "{ids:?}");
        let sides: Vec<AggressorSide> = parsed.iter().map(|trades| trades[0].side).collect();
        assert!(sides.contains(&AggressorSide::Buy) && sides.contains(&AggressorSide::Sell));
        // The third and fourth captures decode to their recorded values.
        let third = &parsed[2][0];
        assert_eq!(third.trade_id, "17133941601");
        assert_eq!(third.ts_ms, 1_795_427_296_236);
        assert_eq!(third.price.to_string(), "61452.8");
        assert_eq!(third.quantity.to_string(), "0.001");
        assert_eq!(third.side, AggressorSide::Sell);
        let fourth = &parsed[3][0];
        assert_eq!(fourth.trade_id, "17133941604");
        assert_eq!(fourth.ts_ms, 1_795_427_296_249);
        assert_eq!(fourth.price.to_string(), "61452.9");
        assert_eq!(fourth.quantity.to_string(), "0.0075");
        assert_eq!(fourth.side, AggressorSide::Buy);
    }

    /// Decodes a `deals` (2006) batch into one trade per entry — arrival
    /// order, contract volumes scaled by the contract size — as Python's
    /// `test_deals_batches_decode_every_deal` pins.
    #[test]
    fn decodes_deal_batches() {
        let deal = |t: i32, i: i64| Deal {
            p: Some("1.5".to_owned()),
            v: Some("3".to_owned()),
            t: Some(t),
            o: None,
            m: None,
            ts: Some(9),
            i: Some(i),
            cts: 0,
        };
        let wrapper = DealWrapper {
            symbol: String::new(),
            channel: "push.deal".to_owned(),
            ts: 0,
            data: Some(DealPayload::Deals(Deals {
                deals: vec![deal(1, 1), deal(2, 2)],
            })),
        };
        let TradeFrame::Trades(trades) = parse_frame(&pb_frame(&wrapper), "BTC_USDT", size(), 0)
        else {
            panic!("batch");
        };
        assert_eq!(trades.len(), 2);
        assert_eq!(trades[0].trade_id, "1");
        assert_eq!(trades[0].side, AggressorSide::Buy);
        assert_eq!(trades[1].trade_id, "2");
        assert_eq!(trades[1].side, AggressorSide::Sell);
        assert_eq!(trades[0].price.to_string(), "1.5");
        assert_eq!(trades[0].quantity.to_string(), "0.0003");
    }

    /// Loses the trades of a deal missing any required field — proto3
    /// presence makes unset optionals absent, and a deal without its
    /// trade ID, time, side, price or volume parses to None as Python's
    /// KeyError does — while a wrapper without the deal payload or for
    /// another channel carries none.
    #[test]
    fn rejects_deals_missing_fields() {
        let wrapper = |data: Option<DealPayload>| DealWrapper {
            symbol: "BTC_USDT".to_owned(),
            channel: "push.deal".to_owned(),
            ts: 0,
            data,
        };
        let deal = Deal {
            p: Some("61450.2".to_owned()),
            v: Some("12".to_owned()),
            t: Some(1),
            o: None,
            m: None,
            ts: Some(1_795_427_295_236),
            i: Some(17_133_941_459),
            cts: 0,
        };
        // A deal without any field carries only the proto3 default cts.
        assert!(matches!(
            parse_frame(
                &pb_frame(&wrapper(Some(DealPayload::Deal(Deal::default())))),
                "BTC_USDT",
                size(),
                0
            ),
            TradeFrame::Malformed
        ));
        for missing in [
            Deal {
                i: None,
                ..deal.clone()
            },
            Deal {
                t: None,
                ..deal.clone()
            },
            Deal {
                ts: None,
                ..deal.clone()
            },
            Deal {
                p: None,
                ..deal.clone()
            },
            Deal {
                v: None,
                ..deal.clone()
            },
        ] {
            assert!(matches!(
                parse_frame(
                    &pb_frame(&wrapper(Some(DealPayload::Deal(missing)))),
                    "BTC_USDT",
                    size(),
                    0
                ),
                TradeFrame::Malformed
            ));
        }
        // The complete deal parses.
        assert!(matches!(
            parse_frame(
                &pb_frame(&wrapper(Some(DealPayload::Deal(deal)))),
                "BTC_USDT",
                size(),
                0
            ),
            TradeFrame::Trades(trades) if trades.len() == 1
        ));
        // A wrapper without the deal payload carries no trades.
        assert!(matches!(
            parse_frame(&pb_frame(&wrapper(None)), "BTC_USDT", size(), 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        // A push for another channel carries no trades.
        let ticker = DealWrapper {
            channel: "push.ticker".to_owned(),
            ..wrapper(None)
        };
        assert!(matches!(
            parse_frame(&pb_frame(&ticker), "BTC_USDT", size(), 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
    }

    /// Checks the transcribed messages against the official definitions.
    #[test]
    fn transcription_matches_official_protos() {
        let wrapper = include_str!("../proto/mexc/ContractWrapper.proto");
        for line in ["Deal deal = 2005;", "Deals deals = 2006;"] {
            assert!(wrapper.contains(line), "{line}");
        }
        // The Market service vendors the unmodified official files.
        let deal = include_str!(
            "../../../joseph-market-engine/src/joseph/market_data/adapters/mexc_proto/Deal.proto"
        );
        for line in [
            "optional string p = 1;",
            "optional string v = 2;",
            "optional int32 t = 3;",
            "optional int32 o = 4;",
            "optional int32 m = 5;",
            "optional int64 ts = 6;",
            "optional int64 i = 7;",
            "int64 cts = 8;",
        ] {
            assert!(deal.contains(line), "{line}");
        }
    }

    /// Reports the Python trade spec: stream-only seconds with no replay
    /// and the venue's taker side, and refuses other IDs.
    #[test]
    fn reports_trade_support() {
        let mexc = adapter(CAPTURE_MS);
        let support = mexc.trade_support(&btc_usdt()).expect("perp support");
        assert_eq!(support.venue, Venue::Mexc);
        assert!(!support.history);
        assert_eq!(support.max_pages, 0);
        assert!(!support.replays_recent);
        assert!(support.buy_volume_method.is_none());
        for rejected in [
            "mexc:spot:BTC_USDT",
            "mexc:perp:BTCUSDT",
            "bybit:perp:BTC_USDT",
        ] {
            assert!(mexc.trade_support(&rejected.parse().unwrap()).is_none());
        }
    }

    /// The market engine wraps the adapter in `SecondsBars`, which needs
    /// both ports; the wrapped capabilities gain the trade-built seconds
    /// timeframes, as Python reports.
    #[test]
    fn wraps_in_seconds_bars() {
        use joseph_contracts::Timeframe;
        use joseph_market_core::{MarketDataPort, seconds::SecondsBars};
        let mexc = adapter(CAPTURE_MS);
        let bars = SecondsBars::new(Arc::new(mexc), Arc::new(FixedClock(AtomicU64::new(0))));
        let caps = bars.capabilities(&btc_usdt()).unwrap();
        for seconds in [
            Timeframe::Second,
            Timeframe::FiveSeconds,
            Timeframe::FifteenSeconds,
            Timeframe::ThirtySeconds,
        ] {
            assert!(caps.timeframes.contains(&seconds));
        }
    }
}
