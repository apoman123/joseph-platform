// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! MEXC futures private WebSocket frames in Protocol Buffers and JSON
//! (port of `mexc_protobuf.py`).
//!
//! MEXC moves its futures WebSocket market data to Protobuf (deadline
//! 2026-12-01); nothing announced covers the private `push.personal.*`
//! channels, so the stream parses both formats on any endpoint: text
//! frames as JSON and binary frames as `ContractWrapper`. A decoded private
//! payload is reshaped to the JSON push layout under the JSON channel name
//! of its payload type, so one parser serves both formats.
//!
//! The messages below are a hand transcription of the official
//! definitions (<https://github.com/mexcdevelop/websocket-future-proto>,
//! Apache-2.0, vendored unmodified in
//! `joseph-execution-engine/src/joseph_execution/adapters/venues/mexc_proto/`);
//! a unit test checks every field against those files. `optional` fields
//! are `Option`s (present only when set), implicit-presence scalars always
//! decode (with their default when absent), like Python's `to_dict`.

use joseph_execution_core::ports::PortResult;
use prost::Message;
use serde_json::{Map, Value, json};

use crate::errors;
use crate::http::parse_json;
use crate::ws::Frame;

/// JSON channel of each decoded `ContractWrapper` payload member, in
/// Python's lookup order.
pub const CHANNELS: &[(&str, &str)] = &[
    ("orderChange", "push.personal.order"),
    ("assetChange", "push.personal.asset"),
    ("orderDealDetail", "push.personal.order.deal"),
    ("contractPlanOrder", "push.personal.plan.order"),
    ("positionChange", "push.personal.position"),
];

/// Decodes a binary push into the JSON frame layout: `channel`, then
/// `symbol` and `ts` when set, and for a private payload its JSON channel
/// and `data`; other payloads keep the wrapper's channel without `data`.
///
/// # Errors
///
/// `INTERNAL` when `frame` is not a `ContractWrapper`.
pub fn decode(frame: &[u8]) -> PortResult<Value> {
    let body = ContractWrapper::decode(frame).map_err(|err| {
        errors::bad_payload("mexc", &format!("undecodable ContractWrapper: {err}"))
    })?;
    let mut result = Map::new();
    result.insert("channel".into(), Value::String(body.channel.clone()));
    if !body.symbol.is_empty() {
        result.insert("symbol".into(), Value::String(body.symbol.clone()));
    }
    if body.ts != 0 {
        result.insert("ts".into(), json!(body.ts));
    }
    let data = if let Some(m) = &body.order_change {
        Some((CHANNELS[0].1, m.to_json()))
    } else if let Some(m) = &body.asset_change {
        Some((CHANNELS[1].1, m.to_json()))
    } else if let Some(m) = &body.order_deal_detail {
        Some((CHANNELS[2].1, m.to_json()))
    } else if let Some(m) = &body.contract_plan_order {
        Some((CHANNELS[3].1, m.to_json()))
    } else {
        body.position_change
            .as_ref()
            .map(|m| (CHANNELS[4].1, m.to_json()))
    };
    if let Some((channel, data)) = data {
        result.insert("channel".into(), Value::String(channel.to_owned()));
        result.insert("data".into(), Value::Object(data));
    }
    Ok(Value::Object(result))
}

/// Parses a frame of either format: text (and binary that starts like
/// JSON) as JSON with exact numbers, other binary frames as Protobuf.
///
/// # Errors
///
/// `INTERNAL` for malformed JSON or Protobuf.
pub fn loads(frame: &Frame) -> PortResult<Value> {
    let bad = |_| errors::bad_payload("mexc", "malformed JSON frame");
    match frame {
        Frame::Text(text) => parse_json(text).map_err(bad),
        Frame::Binary(bytes) if matches!(bytes.first(), Some(b'{' | b'[')) => {
            let text = std::str::from_utf8(bytes)
                .map_err(|_| errors::bad_payload("mexc", "binary frame is not UTF-8"))?;
            parse_json(text).map_err(bad)
        }
        Frame::Binary(bytes) => decode(bytes),
    }
}

/// `ContractWrapper` of the official schema.
#[derive(Clone, PartialEq, prost::Message)]
pub struct ContractWrapper {
    /// `symbol` = 1 (implicit string).
    #[prost(string, tag = "1")]
    pub symbol: String,
    /// `channel` = 2 (implicit string).
    #[prost(string, tag = "2")]
    pub channel: String,
    /// `ts` = 3 (implicit int64).
    #[prost(int64, tag = "3")]
    pub ts: i64,
    /// `orderChange` = 1001 (implicit OrderChange).
    #[prost(message, optional, tag = "1001")]
    pub order_change: Option<OrderChange>,
    /// `assetChange` = 1002 (implicit AssetChange).
    #[prost(message, optional, tag = "1002")]
    pub asset_change: Option<AssetChange>,
    /// `orderDealDetail` = 1008 (implicit OrderDealDetail).
    #[prost(message, optional, tag = "1008")]
    pub order_deal_detail: Option<OrderDealDetail>,
    /// `contractPlanOrder` = 1009 (implicit ContractPlanOrder).
    #[prost(message, optional, tag = "1009")]
    pub contract_plan_order: Option<ContractPlanOrder>,
    /// `positionChange` = 1011 (implicit PositionChange).
    #[prost(message, optional, tag = "1011")]
    pub position_change: Option<PositionChange>,
}

/// `OrderChange` of the official schema.
#[derive(Clone, PartialEq, prost::Message)]
pub struct OrderChange {
    /// `orderId` = 1 (implicit string).
    #[prost(string, tag = "1")]
    pub order_id: String,
    /// `positionId` = 2 (optional int64).
    #[prost(int64, optional, tag = "2")]
    pub position_id: Option<i64>,
    /// `openType` = 3 (implicit int32).
    #[prost(int32, tag = "3")]
    pub open_type: i32,
    /// `side` = 4 (implicit int32).
    #[prost(int32, tag = "4")]
    pub side: i32,
    /// `price` = 5 (optional string).
    #[prost(string, optional, tag = "5")]
    pub price: Option<String>,
    /// `vol` = 6 (implicit string).
    #[prost(string, tag = "6")]
    pub vol: String,
    /// `remainVol` = 7 (implicit string).
    #[prost(string, tag = "7")]
    pub remain_vol: String,
    /// `dealAvgPrice` = 8 (optional string).
    #[prost(string, optional, tag = "8")]
    pub deal_avg_price: Option<String>,
    /// `dealVol` = 9 (implicit string).
    #[prost(string, tag = "9")]
    pub deal_vol: String,
    /// `state` = 10 (implicit int32).
    #[prost(int32, tag = "10")]
    pub state: i32,
    /// `version` = 11 (optional int64).
    #[prost(int64, optional, tag = "11")]
    pub version: Option<i64>,
    /// `category` = 12 (implicit int32).
    #[prost(int32, tag = "12")]
    pub category: i32,
    /// `orderType` = 13 (implicit int64).
    #[prost(int64, tag = "13")]
    pub order_type: i64,
    /// `symbol` = 14 (implicit string).
    #[prost(string, tag = "14")]
    pub symbol: String,
    /// `orderMargin` = 15 (optional string).
    #[prost(string, optional, tag = "15")]
    pub order_margin: Option<String>,
    /// `takerFee` = 16 (optional string).
    #[prost(string, optional, tag = "16")]
    pub taker_fee: Option<String>,
    /// `makerFee` = 17 (optional string).
    #[prost(string, optional, tag = "17")]
    pub maker_fee: Option<String>,
    /// `profit` = 18 (optional string).
    #[prost(string, optional, tag = "18")]
    pub profit: Option<String>,
    /// `feeCurrency` = 19 (implicit string).
    #[prost(string, tag = "19")]
    pub fee_currency: String,
    /// `usedMargin` = 20 (optional string).
    #[prost(string, optional, tag = "20")]
    pub used_margin: Option<String>,
    /// `leverage` = 21 (optional int32).
    #[prost(int32, optional, tag = "21")]
    pub leverage: Option<i32>,
    /// `errorCode` = 22 (implicit int64).
    #[prost(int64, tag = "22")]
    pub error_code: i64,
    /// `externalOid` = 23 (optional string).
    #[prost(string, optional, tag = "23")]
    pub external_oid: Option<String>,
    /// `marketOrderLevel` = 24 (optional int32).
    #[prost(int32, optional, tag = "24")]
    pub market_order_level: Option<i32>,
    /// `positionMode` = 25 (implicit int32).
    #[prost(int32, tag = "25")]
    pub position_mode: i32,
    /// `reduceOnly` = 26 (optional bool).
    #[prost(bool, optional, tag = "26")]
    pub reduce_only: Option<bool>,
    /// `createTime` = 27 (optional int64).
    #[prost(int64, optional, tag = "27")]
    pub create_time: Option<i64>,
    /// `updateTime` = 28 (optional int64).
    #[prost(int64, optional, tag = "28")]
    pub update_time: Option<i64>,
    /// `bboTypeNum` = 29 (implicit int32).
    #[prost(int32, tag = "29")]
    pub bbo_type_num: i32,
    /// `makerFeeRate` = 30 (implicit string).
    #[prost(string, tag = "30")]
    pub maker_fee_rate: String,
    /// `takerFeeRate` = 31 (implicit string).
    #[prost(string, tag = "31")]
    pub taker_fee_rate: String,
    /// `bizSource` = 32 (optional int32).
    #[prost(int32, optional, tag = "32")]
    pub biz_source: Option<i32>,
    /// `sideType` = 33 (optional string).
    #[prost(string, optional, tag = "33")]
    pub side_type: Option<String>,
    /// `positionType` = 34 (optional string).
    #[prost(string, optional, tag = "34")]
    pub position_type: Option<String>,
}

impl OrderChange {
    /// Returns the fields with proto3 presence rules (Python `to_dict`).
    fn to_json(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("orderId".into(), json!(self.order_id));
        if let Some(value) = &self.position_id {
            map.insert("positionId".into(), json!(value));
        }
        map.insert("openType".into(), json!(self.open_type));
        map.insert("side".into(), json!(self.side));
        if let Some(value) = &self.price {
            map.insert("price".into(), json!(value));
        }
        map.insert("vol".into(), json!(self.vol));
        map.insert("remainVol".into(), json!(self.remain_vol));
        if let Some(value) = &self.deal_avg_price {
            map.insert("dealAvgPrice".into(), json!(value));
        }
        map.insert("dealVol".into(), json!(self.deal_vol));
        map.insert("state".into(), json!(self.state));
        if let Some(value) = &self.version {
            map.insert("version".into(), json!(value));
        }
        map.insert("category".into(), json!(self.category));
        map.insert("orderType".into(), json!(self.order_type));
        map.insert("symbol".into(), json!(self.symbol));
        if let Some(value) = &self.order_margin {
            map.insert("orderMargin".into(), json!(value));
        }
        if let Some(value) = &self.taker_fee {
            map.insert("takerFee".into(), json!(value));
        }
        if let Some(value) = &self.maker_fee {
            map.insert("makerFee".into(), json!(value));
        }
        if let Some(value) = &self.profit {
            map.insert("profit".into(), json!(value));
        }
        map.insert("feeCurrency".into(), json!(self.fee_currency));
        if let Some(value) = &self.used_margin {
            map.insert("usedMargin".into(), json!(value));
        }
        if let Some(value) = &self.leverage {
            map.insert("leverage".into(), json!(value));
        }
        map.insert("errorCode".into(), json!(self.error_code));
        if let Some(value) = &self.external_oid {
            map.insert("externalOid".into(), json!(value));
        }
        if let Some(value) = &self.market_order_level {
            map.insert("marketOrderLevel".into(), json!(value));
        }
        map.insert("positionMode".into(), json!(self.position_mode));
        if let Some(value) = &self.reduce_only {
            map.insert("reduceOnly".into(), json!(value));
        }
        if let Some(value) = &self.create_time {
            map.insert("createTime".into(), json!(value));
        }
        if let Some(value) = &self.update_time {
            map.insert("updateTime".into(), json!(value));
        }
        map.insert("bboTypeNum".into(), json!(self.bbo_type_num));
        map.insert("makerFeeRate".into(), json!(self.maker_fee_rate));
        map.insert("takerFeeRate".into(), json!(self.taker_fee_rate));
        if let Some(value) = &self.biz_source {
            map.insert("bizSource".into(), json!(value));
        }
        if let Some(value) = &self.side_type {
            map.insert("sideType".into(), json!(value));
        }
        if let Some(value) = &self.position_type {
            map.insert("positionType".into(), json!(value));
        }
        map
    }
}

/// `AssetChange` of the official schema.
#[derive(Clone, PartialEq, prost::Message)]
pub struct AssetChange {
    /// `currency` = 1 (optional string).
    #[prost(string, optional, tag = "1")]
    pub currency: Option<String>,
    /// `availableBalance` = 2 (optional string).
    #[prost(string, optional, tag = "2")]
    pub available_balance: Option<String>,
    /// `frozenBalance` = 3 (optional string).
    #[prost(string, optional, tag = "3")]
    pub frozen_balance: Option<String>,
    /// `positionMargin` = 4 (optional string).
    #[prost(string, optional, tag = "4")]
    pub position_margin: Option<String>,
    /// `bonus` = 5 (optional string).
    #[prost(string, optional, tag = "5")]
    pub bonus: Option<String>,
}

impl AssetChange {
    /// Returns the fields with proto3 presence rules (Python `to_dict`).
    fn to_json(&self) -> Map<String, Value> {
        let mut map = Map::new();
        if let Some(value) = &self.currency {
            map.insert("currency".into(), json!(value));
        }
        if let Some(value) = &self.available_balance {
            map.insert("availableBalance".into(), json!(value));
        }
        if let Some(value) = &self.frozen_balance {
            map.insert("frozenBalance".into(), json!(value));
        }
        if let Some(value) = &self.position_margin {
            map.insert("positionMargin".into(), json!(value));
        }
        if let Some(value) = &self.bonus {
            map.insert("bonus".into(), json!(value));
        }
        map
    }
}

/// `OrderDealDetail` of the official schema.
#[derive(Clone, PartialEq, prost::Message)]
pub struct OrderDealDetail {
    /// `id` = 1 (optional string).
    #[prost(string, optional, tag = "1")]
    pub id: Option<String>,
    /// `symbol` = 2 (implicit string).
    #[prost(string, tag = "2")]
    pub symbol: String,
    /// `side` = 3 (implicit int32).
    #[prost(int32, tag = "3")]
    pub side: i32,
    /// `vol` = 4 (optional string).
    #[prost(string, optional, tag = "4")]
    pub vol: Option<String>,
    /// `price` = 5 (optional string).
    #[prost(string, optional, tag = "5")]
    pub price: Option<String>,
    /// `feeCurrency` = 6 (optional string).
    #[prost(string, optional, tag = "6")]
    pub fee_currency: Option<String>,
    /// `fee` = 7 (optional string).
    #[prost(string, optional, tag = "7")]
    pub fee: Option<String>,
    /// `timestamp` = 8 (optional int64).
    #[prost(int64, optional, tag = "8")]
    pub timestamp: Option<i64>,
    /// `profit` = 9 (optional string).
    #[prost(string, optional, tag = "9")]
    pub profit: Option<String>,
    /// `taker` = 10 (implicit bool).
    #[prost(bool, tag = "10")]
    pub taker: bool,
    /// `category` = 11 (implicit int32).
    #[prost(int32, tag = "11")]
    pub category: i32,
    /// `orderId` = 12 (implicit string).
    #[prost(string, tag = "12")]
    pub order_id: String,
    /// `isSelf` = 13 (optional bool).
    #[prost(bool, optional, tag = "13")]
    pub is_self: Option<bool>,
    /// `externalOid` = 14 (optional string).
    #[prost(string, optional, tag = "14")]
    pub external_oid: Option<String>,
    /// `positionMode` = 15 (implicit int32).
    #[prost(int32, tag = "15")]
    pub position_mode: i32,
    /// `reduceOnly` = 16 (optional bool).
    #[prost(bool, optional, tag = "16")]
    pub reduce_only: Option<bool>,
    /// `opponentUid` = 17 (optional int64).
    #[prost(int64, optional, tag = "17")]
    pub opponent_uid: Option<i64>,
}

impl OrderDealDetail {
    /// Returns the fields with proto3 presence rules (Python `to_dict`).
    fn to_json(&self) -> Map<String, Value> {
        let mut map = Map::new();
        if let Some(value) = &self.id {
            map.insert("id".into(), json!(value));
        }
        map.insert("symbol".into(), json!(self.symbol));
        map.insert("side".into(), json!(self.side));
        if let Some(value) = &self.vol {
            map.insert("vol".into(), json!(value));
        }
        if let Some(value) = &self.price {
            map.insert("price".into(), json!(value));
        }
        if let Some(value) = &self.fee_currency {
            map.insert("feeCurrency".into(), json!(value));
        }
        if let Some(value) = &self.fee {
            map.insert("fee".into(), json!(value));
        }
        if let Some(value) = &self.timestamp {
            map.insert("timestamp".into(), json!(value));
        }
        if let Some(value) = &self.profit {
            map.insert("profit".into(), json!(value));
        }
        map.insert("taker".into(), json!(self.taker));
        map.insert("category".into(), json!(self.category));
        map.insert("orderId".into(), json!(self.order_id));
        if let Some(value) = &self.is_self {
            map.insert("isSelf".into(), json!(value));
        }
        if let Some(value) = &self.external_oid {
            map.insert("externalOid".into(), json!(value));
        }
        map.insert("positionMode".into(), json!(self.position_mode));
        if let Some(value) = &self.reduce_only {
            map.insert("reduceOnly".into(), json!(value));
        }
        if let Some(value) = &self.opponent_uid {
            map.insert("opponentUid".into(), json!(value));
        }
        map
    }
}

/// `ContractPlanOrder` of the official schema.
#[derive(Clone, PartialEq, prost::Message)]
pub struct ContractPlanOrder {
    /// `id` = 1 (optional string).
    #[prost(string, optional, tag = "1")]
    pub id: Option<String>,
    /// `symbol` = 2 (implicit string).
    #[prost(string, tag = "2")]
    pub symbol: String,
    /// `leverage` = 3 (optional int32).
    #[prost(int32, optional, tag = "3")]
    pub leverage: Option<i32>,
    /// `side` = 4 (implicit int32).
    #[prost(int32, tag = "4")]
    pub side: i32,
    /// `triggerPrice` = 5 (optional string).
    #[prost(string, optional, tag = "5")]
    pub trigger_price: Option<String>,
    /// `price` = 6 (optional string).
    #[prost(string, optional, tag = "6")]
    pub price: Option<String>,
    /// `vol` = 7 (optional string).
    #[prost(string, optional, tag = "7")]
    pub vol: Option<String>,
    /// `openType` = 8 (optional int32).
    #[prost(int32, optional, tag = "8")]
    pub open_type: Option<i32>,
    /// `triggerType` = 9 (implicit int32).
    #[prost(int32, tag = "9")]
    pub trigger_type: i32,
    /// `state` = 10 (implicit int32).
    #[prost(int32, tag = "10")]
    pub state: i32,
    /// `executeCycle` = 11 (optional int32).
    #[prost(int32, optional, tag = "11")]
    pub execute_cycle: Option<i32>,
    /// `trend` = 12 (implicit int32).
    #[prost(int32, tag = "12")]
    pub trend: i32,
    /// `orderType` = 13 (implicit int32).
    #[prost(int32, tag = "13")]
    pub order_type: i32,
    /// `orderId` = 14 (optional string).
    #[prost(string, optional, tag = "14")]
    pub order_id: Option<String>,
    /// `errorCode` = 15 (optional int32).
    #[prost(int32, optional, tag = "15")]
    pub error_code: Option<i32>,
    /// `marketOrderLevel` = 16 (optional int32).
    #[prost(int32, optional, tag = "16")]
    pub market_order_level: Option<i32>,
    /// `createTime` = 17 (implicit int64).
    #[prost(int64, tag = "17")]
    pub create_time: i64,
    /// `updateTime` = 18 (implicit int64).
    #[prost(int64, tag = "18")]
    pub update_time: i64,
    /// `positionMode` = 19 (optional int32).
    #[prost(int32, optional, tag = "19")]
    pub position_mode: Option<i32>,
    /// `lossTrend` = 20 (optional int32).
    #[prost(int32, optional, tag = "20")]
    pub loss_trend: Option<i32>,
    /// `profitTrend` = 21 (optional int32).
    #[prost(int32, optional, tag = "21")]
    pub profit_trend: Option<i32>,
    /// `stopLossPrice` = 22 (optional string).
    #[prost(string, optional, tag = "22")]
    pub stop_loss_price: Option<String>,
    /// `takeProfitPrice` = 23 (optional string).
    #[prost(string, optional, tag = "23")]
    pub take_profit_price: Option<String>,
    /// `reduceOnly` = 24 (implicit bool).
    #[prost(bool, tag = "24")]
    pub reduce_only: bool,
    /// `ensureStopLoss` = 25 (optional int32).
    #[prost(int32, optional, tag = "25")]
    pub ensure_stop_loss: Option<i32>,
    /// `extraTakerFeeRate` = 26 (optional string).
    #[prost(string, optional, tag = "26")]
    pub extra_taker_fee_rate: Option<String>,
}

impl ContractPlanOrder {
    /// Returns the fields with proto3 presence rules (Python `to_dict`).
    fn to_json(&self) -> Map<String, Value> {
        let mut map = Map::new();
        if let Some(value) = &self.id {
            map.insert("id".into(), json!(value));
        }
        map.insert("symbol".into(), json!(self.symbol));
        if let Some(value) = &self.leverage {
            map.insert("leverage".into(), json!(value));
        }
        map.insert("side".into(), json!(self.side));
        if let Some(value) = &self.trigger_price {
            map.insert("triggerPrice".into(), json!(value));
        }
        if let Some(value) = &self.price {
            map.insert("price".into(), json!(value));
        }
        if let Some(value) = &self.vol {
            map.insert("vol".into(), json!(value));
        }
        if let Some(value) = &self.open_type {
            map.insert("openType".into(), json!(value));
        }
        map.insert("triggerType".into(), json!(self.trigger_type));
        map.insert("state".into(), json!(self.state));
        if let Some(value) = &self.execute_cycle {
            map.insert("executeCycle".into(), json!(value));
        }
        map.insert("trend".into(), json!(self.trend));
        map.insert("orderType".into(), json!(self.order_type));
        if let Some(value) = &self.order_id {
            map.insert("orderId".into(), json!(value));
        }
        if let Some(value) = &self.error_code {
            map.insert("errorCode".into(), json!(value));
        }
        if let Some(value) = &self.market_order_level {
            map.insert("marketOrderLevel".into(), json!(value));
        }
        map.insert("createTime".into(), json!(self.create_time));
        map.insert("updateTime".into(), json!(self.update_time));
        if let Some(value) = &self.position_mode {
            map.insert("positionMode".into(), json!(value));
        }
        if let Some(value) = &self.loss_trend {
            map.insert("lossTrend".into(), json!(value));
        }
        if let Some(value) = &self.profit_trend {
            map.insert("profitTrend".into(), json!(value));
        }
        if let Some(value) = &self.stop_loss_price {
            map.insert("stopLossPrice".into(), json!(value));
        }
        if let Some(value) = &self.take_profit_price {
            map.insert("takeProfitPrice".into(), json!(value));
        }
        map.insert("reduceOnly".into(), json!(self.reduce_only));
        if let Some(value) = &self.ensure_stop_loss {
            map.insert("ensureStopLoss".into(), json!(value));
        }
        if let Some(value) = &self.extra_taker_fee_rate {
            map.insert("extraTakerFeeRate".into(), json!(value));
        }
        map
    }
}

/// `PositionChange` of the official schema.
#[derive(Clone, PartialEq, prost::Message)]
pub struct PositionChange {
    /// `positionId` = 1 (implicit int64).
    #[prost(int64, tag = "1")]
    pub position_id: i64,
    /// `symbol` = 2 (implicit string).
    #[prost(string, tag = "2")]
    pub symbol: String,
    /// `state` = 3 (implicit int32).
    #[prost(int32, tag = "3")]
    pub state: i32,
    /// `holdVol` = 4 (optional string).
    #[prost(string, optional, tag = "4")]
    pub hold_vol: Option<String>,
    /// `frozenVol` = 5 (optional string).
    #[prost(string, optional, tag = "5")]
    pub frozen_vol: Option<String>,
    /// `closeVol` = 6 (optional string).
    #[prost(string, optional, tag = "6")]
    pub close_vol: Option<String>,
    /// `holdAvgPrice` = 7 (optional string).
    #[prost(string, optional, tag = "7")]
    pub hold_avg_price: Option<String>,
    /// `holdAvgPriceFullyScale` = 8 (optional string).
    #[prost(string, optional, tag = "8")]
    pub hold_avg_price_fully_scale: Option<String>,
    /// `openAvgPrice` = 9 (optional string).
    #[prost(string, optional, tag = "9")]
    pub open_avg_price: Option<String>,
    /// `openAvgPriceFullyScale` = 10 (optional string).
    #[prost(string, optional, tag = "10")]
    pub open_avg_price_fully_scale: Option<String>,
    /// `closeAvgPrice` = 11 (optional string).
    #[prost(string, optional, tag = "11")]
    pub close_avg_price: Option<String>,
    /// `liquidatePrice` = 12 (optional string).
    #[prost(string, optional, tag = "12")]
    pub liquidate_price: Option<String>,
    /// `oim` = 13 (optional string).
    #[prost(string, optional, tag = "13")]
    pub oim: Option<String>,
    /// `im` = 14 (optional string).
    #[prost(string, optional, tag = "14")]
    pub im: Option<String>,
    /// `mm` = 15 (optional string).
    #[prost(string, optional, tag = "15")]
    pub mm: Option<String>,
    /// `holdFee` = 16 (optional string).
    #[prost(string, optional, tag = "16")]
    pub hold_fee: Option<String>,
    /// `realised` = 17 (optional string).
    #[prost(string, optional, tag = "17")]
    pub realised: Option<String>,
    /// `adlLevel` = 18 (optional int32).
    #[prost(int32, optional, tag = "18")]
    pub adl_level: Option<i32>,
    /// `positionType` = 19 (implicit int32).
    #[prost(int32, tag = "19")]
    pub position_type: i32,
    /// `openType` = 20 (implicit int32).
    #[prost(int32, tag = "20")]
    pub open_type: i32,
    /// `leverage` = 21 (optional int32).
    #[prost(int32, optional, tag = "21")]
    pub leverage: Option<i32>,
    /// `autoAddIm` = 22 (optional bool).
    #[prost(bool, optional, tag = "22")]
    pub auto_add_im: Option<bool>,
    /// `pnl` = 23 (implicit string).
    #[prost(string, tag = "23")]
    pub pnl: String,
    /// `marginRatio` = 24 (optional string).
    #[prost(string, optional, tag = "24")]
    pub margin_ratio: Option<String>,
    /// `createTime` = 25 (optional int64).
    #[prost(int64, optional, tag = "25")]
    pub create_time: Option<i64>,
    /// `updateTime` = 26 (optional int64).
    #[prost(int64, optional, tag = "26")]
    pub update_time: Option<i64>,
    /// `version` = 27 (optional int64).
    #[prost(int64, optional, tag = "27")]
    pub version: Option<i64>,
    /// `newOpenAvgPrice` = 28 (optional string).
    #[prost(string, optional, tag = "28")]
    pub new_open_avg_price: Option<String>,
    /// `newCloseAvgPrice` = 29 (optional string).
    #[prost(string, optional, tag = "29")]
    pub new_close_avg_price: Option<String>,
    /// `closeProfitLoss` = 30 (optional string).
    #[prost(string, optional, tag = "30")]
    pub close_profit_loss: Option<String>,
    /// `fee` = 31 (optional string).
    #[prost(string, optional, tag = "31")]
    pub fee: Option<String>,
    /// `deductFeeList` = 32 (repeated PositionDeductFee).
    #[prost(message, repeated, tag = "32")]
    pub deduct_fee_list: Vec<PositionDeductFee>,
    /// `makerFeeRate` = 33 (implicit string).
    #[prost(string, tag = "33")]
    pub maker_fee_rate: String,
    /// `takerFeeRate` = 34 (implicit string).
    #[prost(string, tag = "34")]
    pub taker_fee_rate: String,
}

impl PositionChange {
    /// Returns the fields with proto3 presence rules (Python `to_dict`).
    fn to_json(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("positionId".into(), json!(self.position_id));
        map.insert("symbol".into(), json!(self.symbol));
        map.insert("state".into(), json!(self.state));
        if let Some(value) = &self.hold_vol {
            map.insert("holdVol".into(), json!(value));
        }
        if let Some(value) = &self.frozen_vol {
            map.insert("frozenVol".into(), json!(value));
        }
        if let Some(value) = &self.close_vol {
            map.insert("closeVol".into(), json!(value));
        }
        if let Some(value) = &self.hold_avg_price {
            map.insert("holdAvgPrice".into(), json!(value));
        }
        if let Some(value) = &self.hold_avg_price_fully_scale {
            map.insert("holdAvgPriceFullyScale".into(), json!(value));
        }
        if let Some(value) = &self.open_avg_price {
            map.insert("openAvgPrice".into(), json!(value));
        }
        if let Some(value) = &self.open_avg_price_fully_scale {
            map.insert("openAvgPriceFullyScale".into(), json!(value));
        }
        if let Some(value) = &self.close_avg_price {
            map.insert("closeAvgPrice".into(), json!(value));
        }
        if let Some(value) = &self.liquidate_price {
            map.insert("liquidatePrice".into(), json!(value));
        }
        if let Some(value) = &self.oim {
            map.insert("oim".into(), json!(value));
        }
        if let Some(value) = &self.im {
            map.insert("im".into(), json!(value));
        }
        if let Some(value) = &self.mm {
            map.insert("mm".into(), json!(value));
        }
        if let Some(value) = &self.hold_fee {
            map.insert("holdFee".into(), json!(value));
        }
        if let Some(value) = &self.realised {
            map.insert("realised".into(), json!(value));
        }
        if let Some(value) = &self.adl_level {
            map.insert("adlLevel".into(), json!(value));
        }
        map.insert("positionType".into(), json!(self.position_type));
        map.insert("openType".into(), json!(self.open_type));
        if let Some(value) = &self.leverage {
            map.insert("leverage".into(), json!(value));
        }
        if let Some(value) = &self.auto_add_im {
            map.insert("autoAddIm".into(), json!(value));
        }
        map.insert("pnl".into(), json!(self.pnl));
        if let Some(value) = &self.margin_ratio {
            map.insert("marginRatio".into(), json!(value));
        }
        if let Some(value) = &self.create_time {
            map.insert("createTime".into(), json!(value));
        }
        if let Some(value) = &self.update_time {
            map.insert("updateTime".into(), json!(value));
        }
        if let Some(value) = &self.version {
            map.insert("version".into(), json!(value));
        }
        if let Some(value) = &self.new_open_avg_price {
            map.insert("newOpenAvgPrice".into(), json!(value));
        }
        if let Some(value) = &self.new_close_avg_price {
            map.insert("newCloseAvgPrice".into(), json!(value));
        }
        if let Some(value) = &self.close_profit_loss {
            map.insert("closeProfitLoss".into(), json!(value));
        }
        if let Some(value) = &self.fee {
            map.insert("fee".into(), json!(value));
        }
        map.insert(
            "deductFeeList".into(),
            Value::Array(
                self.deduct_fee_list
                    .iter()
                    .map(|m| Value::Object(m.to_json()))
                    .collect(),
            ),
        );
        map.insert("makerFeeRate".into(), json!(self.maker_fee_rate));
        map.insert("takerFeeRate".into(), json!(self.taker_fee_rate));
        map
    }
}

/// `PositionDeductFee` of the official schema.
#[derive(Clone, PartialEq, prost::Message)]
pub struct PositionDeductFee {
    /// `currency` = 1 (implicit string).
    #[prost(string, tag = "1")]
    pub currency: String,
    /// `deductFee` = 2 (implicit string).
    #[prost(string, tag = "2")]
    pub deduct_fee: String,
    /// `convertSettleFee` = 3 (implicit string).
    #[prost(string, tag = "3")]
    pub convert_settle_fee: String,
}

impl PositionDeductFee {
    /// Returns the fields with proto3 presence rules (Python `to_dict`).
    fn to_json(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("currency".into(), json!(self.currency));
        map.insert("deductFee".into(), json!(self.deduct_fee));
        map.insert("convertSettleFee".into(), json!(self.convert_settle_fee));
        map
    }
}

/// A transcribed field: `(name, number, kind, label)`; `label` is
/// `optional`, `repeated` or empty (implicit presence).
pub type FieldSpec = (&'static str, u32, &'static str, &'static str);

/// Transcribed messages with their fields (`ContractWrapper` lists only
/// the members used).
pub const MESSAGES: &[(&str, &[FieldSpec])] = &[
    (
        "ContractWrapper",
        &[
            ("symbol", 1, "string", ""),
            ("channel", 2, "string", ""),
            ("ts", 3, "int64", ""),
            ("orderChange", 1001, "OrderChange", ""),
            ("assetChange", 1002, "AssetChange", ""),
            ("orderDealDetail", 1008, "OrderDealDetail", ""),
            ("contractPlanOrder", 1009, "ContractPlanOrder", ""),
            ("positionChange", 1011, "PositionChange", ""),
        ],
    ),
    (
        "OrderChange",
        &[
            ("orderId", 1, "string", ""),
            ("positionId", 2, "int64", "optional"),
            ("openType", 3, "int32", ""),
            ("side", 4, "int32", ""),
            ("price", 5, "string", "optional"),
            ("vol", 6, "string", ""),
            ("remainVol", 7, "string", ""),
            ("dealAvgPrice", 8, "string", "optional"),
            ("dealVol", 9, "string", ""),
            ("state", 10, "int32", ""),
            ("version", 11, "int64", "optional"),
            ("category", 12, "int32", ""),
            ("orderType", 13, "int64", ""),
            ("symbol", 14, "string", ""),
            ("orderMargin", 15, "string", "optional"),
            ("takerFee", 16, "string", "optional"),
            ("makerFee", 17, "string", "optional"),
            ("profit", 18, "string", "optional"),
            ("feeCurrency", 19, "string", ""),
            ("usedMargin", 20, "string", "optional"),
            ("leverage", 21, "int32", "optional"),
            ("errorCode", 22, "int64", ""),
            ("externalOid", 23, "string", "optional"),
            ("marketOrderLevel", 24, "int32", "optional"),
            ("positionMode", 25, "int32", ""),
            ("reduceOnly", 26, "bool", "optional"),
            ("createTime", 27, "int64", "optional"),
            ("updateTime", 28, "int64", "optional"),
            ("bboTypeNum", 29, "int32", ""),
            ("makerFeeRate", 30, "string", ""),
            ("takerFeeRate", 31, "string", ""),
            ("bizSource", 32, "int32", "optional"),
            ("sideType", 33, "string", "optional"),
            ("positionType", 34, "string", "optional"),
        ],
    ),
    (
        "AssetChange",
        &[
            ("currency", 1, "string", "optional"),
            ("availableBalance", 2, "string", "optional"),
            ("frozenBalance", 3, "string", "optional"),
            ("positionMargin", 4, "string", "optional"),
            ("bonus", 5, "string", "optional"),
        ],
    ),
    (
        "OrderDealDetail",
        &[
            ("id", 1, "string", "optional"),
            ("symbol", 2, "string", ""),
            ("side", 3, "int32", ""),
            ("vol", 4, "string", "optional"),
            ("price", 5, "string", "optional"),
            ("feeCurrency", 6, "string", "optional"),
            ("fee", 7, "string", "optional"),
            ("timestamp", 8, "int64", "optional"),
            ("profit", 9, "string", "optional"),
            ("taker", 10, "bool", ""),
            ("category", 11, "int32", ""),
            ("orderId", 12, "string", ""),
            ("isSelf", 13, "bool", "optional"),
            ("externalOid", 14, "string", "optional"),
            ("positionMode", 15, "int32", ""),
            ("reduceOnly", 16, "bool", "optional"),
            ("opponentUid", 17, "int64", "optional"),
        ],
    ),
    (
        "ContractPlanOrder",
        &[
            ("id", 1, "string", "optional"),
            ("symbol", 2, "string", ""),
            ("leverage", 3, "int32", "optional"),
            ("side", 4, "int32", ""),
            ("triggerPrice", 5, "string", "optional"),
            ("price", 6, "string", "optional"),
            ("vol", 7, "string", "optional"),
            ("openType", 8, "int32", "optional"),
            ("triggerType", 9, "int32", ""),
            ("state", 10, "int32", ""),
            ("executeCycle", 11, "int32", "optional"),
            ("trend", 12, "int32", ""),
            ("orderType", 13, "int32", ""),
            ("orderId", 14, "string", "optional"),
            ("errorCode", 15, "int32", "optional"),
            ("marketOrderLevel", 16, "int32", "optional"),
            ("createTime", 17, "int64", ""),
            ("updateTime", 18, "int64", ""),
            ("positionMode", 19, "int32", "optional"),
            ("lossTrend", 20, "int32", "optional"),
            ("profitTrend", 21, "int32", "optional"),
            ("stopLossPrice", 22, "string", "optional"),
            ("takeProfitPrice", 23, "string", "optional"),
            ("reduceOnly", 24, "bool", ""),
            ("ensureStopLoss", 25, "int32", "optional"),
            ("extraTakerFeeRate", 26, "string", "optional"),
        ],
    ),
    (
        "PositionChange",
        &[
            ("positionId", 1, "int64", ""),
            ("symbol", 2, "string", ""),
            ("state", 3, "int32", ""),
            ("holdVol", 4, "string", "optional"),
            ("frozenVol", 5, "string", "optional"),
            ("closeVol", 6, "string", "optional"),
            ("holdAvgPrice", 7, "string", "optional"),
            ("holdAvgPriceFullyScale", 8, "string", "optional"),
            ("openAvgPrice", 9, "string", "optional"),
            ("openAvgPriceFullyScale", 10, "string", "optional"),
            ("closeAvgPrice", 11, "string", "optional"),
            ("liquidatePrice", 12, "string", "optional"),
            ("oim", 13, "string", "optional"),
            ("im", 14, "string", "optional"),
            ("mm", 15, "string", "optional"),
            ("holdFee", 16, "string", "optional"),
            ("realised", 17, "string", "optional"),
            ("adlLevel", 18, "int32", "optional"),
            ("positionType", 19, "int32", ""),
            ("openType", 20, "int32", ""),
            ("leverage", 21, "int32", "optional"),
            ("autoAddIm", 22, "bool", "optional"),
            ("pnl", 23, "string", ""),
            ("marginRatio", 24, "string", "optional"),
            ("createTime", 25, "int64", "optional"),
            ("updateTime", 26, "int64", "optional"),
            ("version", 27, "int64", "optional"),
            ("newOpenAvgPrice", 28, "string", "optional"),
            ("newCloseAvgPrice", 29, "string", "optional"),
            ("closeProfitLoss", 30, "string", "optional"),
            ("fee", 31, "string", "optional"),
            ("deductFeeList", 32, "PositionDeductFee", "repeated"),
            ("makerFeeRate", 33, "string", ""),
            ("takerFeeRate", 34, "string", ""),
        ],
    ),
    (
        "PositionDeductFee",
        &[
            ("currency", 1, "string", ""),
            ("deductFee", 2, "string", ""),
            ("convertSettleFee", 3, "string", ""),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;

    use super::*;

    /// An owned field as `(name, number, kind, label)`.
    type Owned = (String, u32, String, String);

    /// Returns the message bodies of the vendored `.proto` files by name,
    /// without `//` comments.
    fn official_blocks() -> BTreeMap<String, String> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../joseph-execution-engine/src/joseph_execution/adapters/venues/mexc_proto");
        let mut blocks = BTreeMap::new();
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
            .expect("the vendored proto directory exists")
            .map(|entry| entry.expect("entries are readable").path())
            .filter(|p| p.extension().is_some_and(|e| e == "proto"))
            .collect();
        paths.sort();
        for path in paths {
            let raw = std::fs::read_to_string(&path).expect("proto files are UTF-8");
            let text: String = raw
                .lines()
                .map(|line| line.split("//").next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n");
            let mut rest = text.as_str();
            while let Some(at) = rest.find("message ") {
                let after = &rest[at + "message ".len()..];
                let Some(open) = after.find('{') else {
                    break;
                };
                let name = after[..open].trim().to_owned();
                let body_start = &after[open + 1..];
                let mut depth = 1;
                let mut end = 0;
                for (i, c) in body_start.char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                blocks.insert(name, body_start[..end].to_owned());
                rest = &body_start[end..];
            }
        }
        blocks
    }

    /// Lists the fields declared in a message `body`.
    fn official_fields(body: &str) -> BTreeSet<Owned> {
        let mut fields = BTreeSet::new();
        for statement in body.split(';') {
            let statement = statement.rsplit(['{', '}']).next().unwrap_or("");
            let tokens: Vec<&str> = statement.split_whitespace().collect();
            let (label, rest) = match tokens.first() {
                Some(&"optional") | Some(&"repeated") => (tokens[0], &tokens[1..]),
                _ => ("", &tokens[..]),
            };
            if let [kind, name, "=", number] = rest
                && let Ok(number) = number.parse()
            {
                fields.insert((
                    (*name).to_owned(),
                    number,
                    (*kind).to_owned(),
                    label.to_owned(),
                ));
            }
        }
        fields
    }

    /// Every transcribed field has the official name, number, type and
    /// label; only `ContractWrapper` may list a subset.
    #[test]
    fn transcription_matches_the_vendored_proto_files() {
        let blocks = official_blocks();
        for (name, fields) in MESSAGES {
            let transcribed: BTreeSet<Owned> = fields
                .iter()
                .map(|(n, number, kind, label)| {
                    (
                        (*n).to_owned(),
                        *number,
                        (*kind).to_owned(),
                        (*label).to_owned(),
                    )
                })
                .collect();
            let official = official_fields(&blocks[*name]);
            if *name == "ContractWrapper" {
                assert!(transcribed.is_subset(&official), "{name}");
            } else {
                assert_eq!(transcribed, official, "{name}");
            }
        }
        let members: BTreeSet<&str> = MESSAGES[0]
            .1
            .iter()
            .filter(|f| f.1 > 1000)
            .map(|f| f.0)
            .collect();
        let channels: BTreeSet<&str> = CHANNELS.iter().map(|c| c.0).collect();
        assert_eq!(members, channels);
    }

    /// An order push decodes to the JSON layout with defaults and presence.
    #[test]
    fn order_push_decodes_to_the_json_layout() {
        let wrapper = ContractWrapper {
            symbol: "BTC_USDT".into(),
            channel: "push.personal.order".into(),
            ts: 7,
            order_change: Some(OrderChange {
                order_id: "7".into(),
                symbol: "BTC_USDT".into(),
                deal_vol: "5".into(),
                state: 2,
                external_oid: Some("j1".into()),
                ..OrderChange::default()
            }),
            ..ContractWrapper::default()
        };
        let decoded = loads(&Frame::Binary(wrapper.encode_to_vec())).unwrap();
        assert_eq!(decoded["channel"], "push.personal.order");
        assert_eq!(decoded["ts"], 7);
        let data = &decoded["data"];
        assert_eq!(data["errorCode"], 0);
        assert_eq!(data["externalOid"], "j1");
        assert!(data.get("price").is_none() && data.get("updateTime").is_none());
        let deal = ContractWrapper {
            order_deal_detail: Some(OrderDealDetail::default()),
            ..ContractWrapper::default()
        };
        let decoded = decode(&deal.encode_to_vec()).unwrap();
        assert_eq!(decoded["data"]["taker"], false);
        assert_eq!(decoded.get("symbol"), None);
        let position = ContractWrapper {
            position_change: Some(PositionChange::default()),
            ..ContractWrapper::default()
        };
        assert_eq!(
            decode(&position.encode_to_vec()).unwrap()["data"]["deductFeeList"],
            json!([])
        );
    }

    /// Unknown members keep the wrapper channel; JSON-like binary parses
    /// as JSON; corrupt Protobuf is refused.
    #[test]
    fn other_frames() {
        let wrapper = ContractWrapper {
            channel: "push.personal.leverage.mode".into(),
            ..ContractWrapper::default()
        };
        let mut bytes = wrapper.encode_to_vec();
        bytes.extend_from_slice(b"\xe2\x3e\x00");
        assert_eq!(
            decode(&bytes).unwrap(),
            json!({"channel": "push.personal.leverage.mode"})
        );
        let text = r#"{"channel":"push.personal.asset","data":{"positionMargin":0.1}}"#;
        let parsed = loads(&Frame::Binary(text.as_bytes().to_vec())).unwrap();
        assert_eq!(parsed["data"]["positionMargin"].to_string(), "0.1");
        for corrupt in [&b"\xff\xff\xff"[..], &b"\x12\x05ab"[..]] {
            assert!(loads(&Frame::Binary(corrupt.to_vec())).is_err());
        }
    }
}
