// SPDX-License-Identifier: AGPL-3.0-only
//! Market's versioned HTTP and WebSocket messages as the chart reads them,
//! and the loaded bars of one series.
//!
//! Prices arrive as contract decimal strings and become `f64` here, because
//! the chart only displays them; nothing on an order path reads these values.

use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Most bars kept for one series; older pages are dropped first.
pub const MAX_BARS: usize = 20_000;

/// Bars requested per history page.
pub const PAGE_BARS: u32 = 500;

/// One OHLCV bar of the chart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candle {
    /// Inclusive bar start in UTC epoch milliseconds.
    pub start_ms: i64,
    /// Exclusive bar end in UTC epoch milliseconds.
    pub end_ms: i64,
    /// Opening price.
    pub open: f64,
    /// Highest price.
    pub high: f64,
    /// Lowest price.
    pub low: f64,
    /// Closing or latest price.
    pub close: f64,
    /// Base-asset volume, `NaN` when unknown.
    pub volume: f64,
    /// Whether the bar is confirmed.
    pub is_final: bool,
    /// Revision of a confirmed bar.
    pub revision: u64,
    /// Exchange or receive time of the observation, for ordering open bars.
    pub observed_ms: i64,
}

/// A candle as the contract spells it.
#[derive(Deserialize)]
struct WireCandle {
    /// Inclusive start.
    start_ms: i64,
    /// Exclusive end.
    end_ms: i64,
    /// Decimal string open.
    open: String,
    /// Decimal string high.
    high: String,
    /// Decimal string low.
    low: String,
    /// Decimal string close.
    close: String,
    /// Decimal string base volume.
    #[serde(default)]
    base_volume: Option<String>,
    /// Whether the bar is confirmed.
    is_final: bool,
    /// Revision counter.
    #[serde(default)]
    revision: u64,
    /// Receive time.
    #[serde(default)]
    received_at_ms: Option<i64>,
    /// Exchange time.
    #[serde(default)]
    event_ts_ms: Option<i64>,
    /// Data source such as `binance.ws`.
    #[serde(default)]
    source: Option<String>,
}

/// Why a Market message could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageError {
    /// The body is not the expected JSON shape.
    Shape(String),
    /// A price is not a finite decimal or breaks OHLC order.
    Price,
}

impl std::fmt::Display for MessageError {
    /// Writes a short description for the status bar.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MessageError::Shape(detail) => write!(f, "unexpected response: {detail}"),
            MessageError::Price => write!(f, "invalid candle prices"),
        }
    }
}

impl WireCandle {
    /// Converts the wire candle into a display candle and reports whether its
    /// source is a live (WebSocket) feed. Fails on unreadable prices.
    fn into_candle(self) -> Result<(Candle, bool), MessageError> {
        let price = |text: &str| {
            text.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or(MessageError::Price)
        };
        let candle = Candle {
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            open: price(&self.open)?,
            high: price(&self.high)?,
            low: price(&self.low)?,
            close: price(&self.close)?,
            volume: self
                .base_volume
                .as_deref()
                .and_then(|v| v.parse().ok())
                .unwrap_or(f64::NAN),
            is_final: self.is_final,
            revision: self.revision,
            observed_ms: self.event_ts_ms.or(self.received_at_ms).unwrap_or(0),
        };
        if candle.high < candle.open.max(candle.close) || candle.low > candle.open.min(candle.close)
        {
            return Err(MessageError::Price);
        }
        let live = self.source.as_deref().is_some_and(|s| s.ends_with(".ws"));
        Ok((candle, live))
    }
}

/// A page of history from `GET /v1/candles`.
#[derive(Clone, Debug, PartialEq)]
pub struct CandleBatch {
    /// Candles in ascending start order.
    pub candles: Vec<Candle>,
    /// Whether Market reports the window without gaps.
    pub complete: bool,
    /// Source of the batch, such as `binance.rest`.
    pub source: String,
}

/// Reads a contract `CandleBatch` from `text`.
pub fn parse_batch(text: &str) -> Result<CandleBatch, MessageError> {
    /// The fields of a batch the chart uses.
    #[derive(Deserialize)]
    struct Wire {
        /// The candles.
        candles: Vec<WireCandle>,
        /// Gap flag.
        #[serde(default)]
        complete: bool,
        /// Source name.
        #[serde(default)]
        source: String,
    }
    let wire: Wire =
        serde_json::from_str(text).map_err(|err| MessageError::Shape(err.to_string()))?;
    let mut candles = wire
        .candles
        .into_iter()
        .map(|c| c.into_candle().map(|(candle, _)| candle))
        .collect::<Result<Vec<_>, _>>()?;
    candles.sort_by_key(|c| c.start_ms);
    Ok(CandleBatch {
        candles,
        complete: wire.complete,
        source: wire.source,
    })
}

/// One message of the market stream that concerns the chart.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    /// A candle of a subscribed series changed.
    Candle {
        /// Envelope sequence, for resuming after a reconnect.
        sequence: i64,
        /// Instrument of the candle.
        instrument_id: String,
        /// Timeframe token of the candle.
        timeframe: String,
        /// The candle.
        candle: Candle,
        /// Whether it came from a live feed rather than a backfill.
        live: bool,
    },
    /// The client missed envelopes and must reload history.
    SnapshotRequired {
        /// Whether the candle channel must also be subscribed again.
        resubscribe: bool,
    },
    /// The server reported a problem with the subscription or feed.
    Error(String),
    /// Anything else (heartbeats, acknowledgements).
    Other,
}

/// The reason Market gives when a candle channel was dropped.
const RESUBSCRIBE_REASON: &str = "candle stream must be resubscribed";

/// Classifies the market stream text frame `text`.
pub fn parse_stream(text: &str) -> StreamEvent {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return StreamEvent::Other;
    };
    let payload = value.get("payload").cloned().unwrap_or(Value::Null);
    match value.get("type").and_then(Value::as_str) {
        Some("candle.updated") => {
            let text_of = |key: &str| {
                payload
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let instrument_id = text_of("instrument_id");
            let timeframe = text_of("timeframe");
            let Ok(wire) = serde_json::from_value::<WireCandle>(payload) else {
                return StreamEvent::Other;
            };
            let Ok((candle, live)) = wire.into_candle() else {
                return StreamEvent::Other;
            };
            StreamEvent::Candle {
                sequence: value.get("sequence").and_then(Value::as_i64).unwrap_or(0),
                instrument_id,
                timeframe,
                candle,
                live,
            }
        }
        Some("snapshot_required") => StreamEvent::SnapshotRequired {
            resubscribe: payload.get("reason").and_then(Value::as_str) == Some(RESUBSCRIBE_REASON),
        },
        Some("error") => StreamEvent::Error(
            payload
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("stream error")
                .to_owned(),
        ),
        _ => StreamEvent::Other,
    }
}

/// Returns the subscribe request for the candles of `instrument_id` at
/// `timeframe`, resuming after `last_sequence` when known.
pub fn subscribe_message(
    instrument_id: &str,
    timeframe: &str,
    last_sequence: Option<i64>,
) -> String {
    let mut message = json!({
        "action": "subscribe",
        "channels": [{
            "channel": "candles",
            "instrument_id": instrument_id,
            "timeframe": timeframe,
        }],
    });
    if let Some(sequence) = last_sequence {
        message["last_sequence"] = json!(sequence);
    }
    message.to_string()
}

/// Returns the history query string for `instrument_id` at `timeframe`,
/// ending before `before_ms` when paging into the past.
pub fn candles_query(instrument_id: &str, timeframe: &str, before_ms: Option<i64>) -> String {
    let mut query = format!(
        "/v1/candles?instrument_id={}&tf={}&limit={PAGE_BARS}",
        encode(instrument_id),
        encode(timeframe)
    );
    if let Some(before) = before_ms {
        query.push_str(&format!("&to_ms={before}"));
    }
    query
}

/// Percent-encodes `text` for a query value (RFC 3986 unreserved kept).
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The loaded bars of one series, keyed by start time.
#[derive(Clone, Debug, Default)]
pub struct BarStore {
    /// Bars by start time.
    bars: BTreeMap<i64, Candle>,
    /// Whether Market has no older history.
    exhausted: bool,
}

impl BarStore {
    /// Returns an empty store.
    pub fn new() -> BarStore {
        BarStore::default()
    }

    /// Applies `candle` unless it is older than what the store holds: a
    /// confirmed bar is only replaced by a newer confirmed revision, and an
    /// open bar only by a confirmed bar or a later observation. Returns
    /// whether the store changed.
    pub fn accept(&mut self, candle: Candle) -> bool {
        if let Some(prior) = self.bars.get(&candle.start_ms) {
            let stale = if prior.is_final {
                !candle.is_final || prior.revision > candle.revision
            } else {
                !candle.is_final && prior.observed_ms > candle.observed_ms
            };
            if stale || *prior == candle {
                return false;
            }
        }
        self.bars.insert(candle.start_ms, candle);
        while self.bars.len() > MAX_BARS {
            self.bars.pop_first();
        }
        true
    }

    /// Merges an older history `page` requested before the oldest bar.
    /// An empty page marks the history exhausted. Returns how many bars were
    /// added.
    pub fn merge_page(&mut self, page: &[Candle]) -> usize {
        if page.is_empty() {
            self.exhausted = true;
            return 0;
        }
        let before = self.bars.len();
        for candle in page {
            self.accept(*candle);
        }
        self.bars.len().saturating_sub(before)
    }

    /// Returns whether Market has no history older than the oldest bar.
    pub fn exhausted(&self) -> bool {
        self.exhausted
    }

    /// Returns the number of bars.
    pub fn len(&self) -> usize {
        self.bars.len()
    }

    /// Returns whether no bar is loaded.
    pub fn is_empty(&self) -> bool {
        self.bars.is_empty()
    }

    /// Returns the oldest bar.
    pub fn first(&self) -> Option<&Candle> {
        self.bars.values().next()
    }

    /// Returns the newest bar.
    pub fn last(&self) -> Option<&Candle> {
        self.bars.values().next_back()
    }

    /// Returns the bars in ascending start order.
    pub fn to_vec(&self) -> Vec<Candle> {
        self.bars.values().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a candle at `start_ms` closing at `close`.
    fn candle(
        start_ms: i64,
        close: f64,
        is_final: bool,
        revision: u64,
        observed_ms: i64,
    ) -> Candle {
        Candle {
            start_ms,
            end_ms: start_ms + 60_000,
            open: close,
            high: close + 1.0,
            low: close - 1.0,
            close,
            volume: 1.0,
            is_final,
            revision,
            observed_ms,
        }
    }

    /// Reads decimal-string prices and rejects broken OHLC order.
    #[test]
    fn parses_contract_batches() {
        let text = r#"{"candles":[
            {"start_ms":60000,"end_ms":120000,"open":"2","high":"3","low":"1","close":"2.5","base_volume":"4","is_final":true,"revision":0,"source":"binance.rest"},
            {"start_ms":0,"end_ms":60000,"open":"1","high":"2","low":"0.5","close":"1.5","is_final":true}
        ],"complete":true,"source":"mock.rest"}"#;
        let batch = parse_batch(text).unwrap();
        assert_eq!(batch.candles.len(), 2);
        assert_eq!(batch.candles[0].start_ms, 0);
        assert_eq!(batch.candles[1].close, 2.5);
        assert!(batch.candles[0].volume.is_nan());
        assert!(batch.complete);
        let broken = r#"{"candles":[{"start_ms":0,"end_ms":1,"open":"5","high":"2","low":"1","close":"1","is_final":true}]}"#;
        assert_eq!(parse_batch(broken), Err(MessageError::Price));
        assert!(matches!(parse_batch("[]"), Err(MessageError::Shape(_))));
    }

    /// Classifies candle updates, snapshot requests and errors.
    #[test]
    fn classifies_stream_frames() {
        let update = r#"{"type":"candle.updated","sequence":7,"payload":{"instrument_id":"binance:spot:BTCUSDT","timeframe":"1m","start_ms":0,"end_ms":60000,"open":"1","high":"2","low":"1","close":"2","is_final":false,"revision":0,"source":"mock.ws","received_at_ms":5}}"#;
        match parse_stream(update) {
            StreamEvent::Candle {
                sequence,
                timeframe,
                candle,
                live,
                ..
            } => {
                assert_eq!((sequence, timeframe.as_str(), live), (7, "1m", true));
                assert_eq!(candle.observed_ms, 5);
            }
            other => panic!("unexpected {other:?}"),
        }
        let snapshot = r#"{"type":"snapshot_required","payload":{"reason":"candle stream must be resubscribed"}}"#;
        assert_eq!(
            parse_stream(snapshot),
            StreamEvent::SnapshotRequired { resubscribe: true }
        );
        assert_eq!(
            parse_stream(r#"{"type":"error","payload":{"message":"gone"}}"#),
            StreamEvent::Error("gone".into())
        );
        assert_eq!(parse_stream("{oops"), StreamEvent::Other);
        assert_eq!(parse_stream(r#"{"type":"heartbeat"}"#), StreamEvent::Other);
    }

    /// Builds subscriptions and encoded history queries.
    #[test]
    fn builds_requests() {
        let message: Value =
            serde_json::from_str(&subscribe_message("binance:spot:BTCUSDT", "5m", Some(3)))
                .unwrap();
        assert_eq!(message["channels"][0]["timeframe"], "5m");
        assert_eq!(message["last_sequence"], 3);
        assert_eq!(
            candles_query("binance:spot:BTCUSDT", "1M", Some(10)),
            "/v1/candles?instrument_id=binance%3Aspot%3ABTCUSDT&tf=1M&limit=500&to_ms=10"
        );
    }

    /// Confirmed bars win over open bars, newer observations over older ones.
    #[test]
    fn store_keeps_newest_observation() {
        let mut store = BarStore::new();
        assert!(store.accept(candle(0, 10.0, false, 0, 5)));
        assert!(!store.accept(candle(0, 11.0, false, 0, 4)));
        assert!(store.accept(candle(0, 12.0, false, 0, 6)));
        assert!(store.accept(candle(0, 13.0, true, 1, 7)));
        assert!(!store.accept(candle(0, 14.0, false, 0, 9)));
        assert!(!store.accept(candle(0, 15.0, true, 0, 9)));
        assert!(store.accept(candle(0, 16.0, true, 2, 9)));
        assert_eq!(store.last().unwrap().close, 16.0);
    }

    /// Pages prepend history and an empty page ends paging.
    #[test]
    fn store_pages_history() {
        let mut store = BarStore::new();
        store.accept(candle(120_000, 3.0, true, 0, 0));
        let page = [candle(0, 1.0, true, 0, 0), candle(60_000, 2.0, true, 0, 0)];
        assert_eq!(store.merge_page(&page), 2);
        assert_eq!(store.first().unwrap().start_ms, 0);
        assert!(!store.exhausted());
        assert_eq!(store.merge_page(&[]), 0);
        assert!(store.exhausted());
        assert_eq!(store.len(), 3);
    }
}
