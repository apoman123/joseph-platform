// SPDX-License-Identifier: MIT
//! Hyperliquid public trades for seconds bars: the `trades` subscription,
//! as the Python service reads it.
//!
//! `side` is the aggressor (`B` buy, `A` sell). `tid` is a hash, unique but
//! not monotonic, so trades are keyed `{time}-{tid}`. Subscribing replays
//! the latest trades, which proves continuity after a short reconnect when
//! the replay overlaps the last trade seen. There is no public time-range
//! trade history, so seconds bars exist only from a live session and longer
//! outages are gaps.
//! [WebSocket subscriptions](https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/websocket/subscriptions)

use crate::{
    hyperliquid::{Hyperliquid, coin},
    normalize::exact_decimal,
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Instrument, Venue};
use joseph_market_core::{
    MarketError,
    seconds::{TradeFrame, TradeFrames, TradePort, TradeSupport},
    trades::{AggressorSide, Trade},
};
use serde_json::{Value, json};
use std::time::Duration;

/// Application ping sent on the trade stream and its period.
const PING: (&str, Duration) = (r#"{"method":"ping"}"#, Duration::from_secs(5));
/// Longest silence tolerated on the trade stream.
const IDLE: Duration = Duration::from_secs(30);

/// Parses one `trades` channel row of `coin` received at `now_ms`, or
/// returns None when a field is missing or malformed.
fn parse_row(row: &Value, now_ms: u64) -> Option<Trade> {
    let time = row.get("time")?.as_u64()?;
    let tid = match row.get("tid")? {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    Some(Trade {
        trade_id: format!("{time}-{tid}"),
        ts_ms: time,
        received_at_ms: now_ms,
        price: exact_decimal(row.get("px")?.as_str()?).ok()?,
        quantity: exact_decimal(row.get("sz")?.as_str()?).ok()?,
        quote_quantity: None,
        side: match row.get("side")?.as_str()? {
            "B" => AggressorSide::Buy,
            "A" => AggressorSide::Sell,
            _ => AggressorSide::Unknown,
        },
        aggregated: false,
    })
}

/// Parses one stream `frame` for the native `coin` received at `now_ms`:
/// its trades ascending by time (none for acknowledgements, pongs and other
/// coins), or Malformed for a trades frame that does not parse.
pub(crate) fn parse_frame(frame: &str, coin: &str, now_ms: u64) -> TradeFrame {
    let Ok(message) = serde_json::from_str::<Value>(frame) else {
        return TradeFrame::Malformed;
    };
    if message.get("channel").and_then(Value::as_str) != Some("trades") {
        return TradeFrame::Trades(Vec::new());
    }
    let Some(rows) = message.get("data").and_then(Value::as_array) else {
        return TradeFrame::Malformed;
    };
    let mut trades = Vec::new();
    for row in rows {
        if !row.is_object() {
            return TradeFrame::Malformed;
        }
        if row.get("coin").and_then(Value::as_str) != Some(coin) {
            continue;
        }
        match parse_row(row, now_ms) {
            Some(trade) => trades.push(trade),
            None => return TradeFrame::Malformed,
        }
    }
    trades.sort_by_key(|trade| trade.ts_ms);
    TradeFrame::Trades(trades)
}

impl TradePort for Hyperliquid {
    /// Builds seconds bars of every perpetual from the live trade stream
    /// only; the venue publishes no time-range trade history.
    fn trade_support(&self, instrument: &Instrument) -> Option<TradeSupport> {
        coin(instrument).ok()?;
        Some(TradeSupport {
            venue: Venue::Hyperliquid,
            history: false,
            max_pages: 0,
            replays_recent: true,
            buy_volume_method: None,
        })
    }

    /// Subscribes to the `trades` channel of `instrument`'s native coin.
    fn connect_trades(
        &self,
        instrument: &Instrument,
    ) -> BoxFuture<'_, Result<TradeFrames, MarketError>> {
        let coin = coin(instrument);
        Box::pin(async move {
            let coin = coin?;
            let subscribe = json!({"method": "subscribe", "subscription": {
                "type": "trades", "coin": coin,
            }});
            let frames = ws::open(ws::Channel {
                url: self.endpoints.ws.clone(),
                subscribe: Some(subscribe.to_string()),
                keepalive: Some(PING),
                idle: IDLE,
            })
            .await?;
            let clock = self.info.clock.clone();
            let trades: TradeFrames = Box::pin(
                frames
                    .map(move |frame| frame.map(|text| parse_frame(&text, &coin, clock.now_ms()))),
            );
            Ok(trades)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keys trades by time and hash, reads the aggressor and keeps only
    /// the subscribed coin, sorted by time.
    #[test]
    fn parses_trade_frames() {
        let frame = r#"{"channel":"trades","data":[
            {"coin":"BTC","side":"A","px":"97000.5","sz":"0.01","time":1795277520200,"hash":"0x1","tid":77,"users":["a","b"]},
            {"coin":"BTC","side":"B","px":"97001","sz":"0.02","time":1795277520100,"hash":"0x2","tid":76,"users":["a","b"]},
            {"coin":"ETH","side":"B","px":"3000","sz":"1","time":1795277520150,"hash":"0x3","tid":5,"users":["a","b"]}
        ]}"#;
        let TradeFrame::Trades(trades) = parse_frame(frame, "BTC", 9) else {
            panic!("trades frame");
        };
        assert_eq!(trades.len(), 2);
        assert_eq!(trades[0].trade_id, "1795277520100-76");
        assert_eq!(trades[0].side, AggressorSide::Buy);
        assert_eq!(trades[1].side, AggressorSide::Sell);
        assert!(!trades[0].aggregated);
        assert!(matches!(
            parse_frame(r#"{"channel":"pong"}"#, "BTC", 9),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        assert!(matches!(
            parse_frame(r#"{"channel":"trades","data":{}}"#, "BTC", 9),
            TradeFrame::Malformed
        ));
        assert!(matches!(
            parse_frame(
                r#"{"channel":"trades","data":[{"coin":"BTC","px":"1"}]}"#,
                "BTC",
                9
            ),
            TradeFrame::Malformed
        ));
    }
}
