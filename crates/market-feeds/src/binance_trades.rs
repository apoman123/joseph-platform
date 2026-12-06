// SPDX-License-Identifier: MIT
//! Binance USDⓈ-M public trades for seconds bars: the `aggTrades` REST
//! history and the `<symbol>@aggTrade` stream, as the Python service reads
//! them.
//!
//! `aggTrades` (request weight 20, no key) pages oldest first with
//! inclusive `startTime` and `endTime`, at most 1,000 rows a request and a
//! window shorter than one hour, and reaches back 48 hours. Requests are
//! spaced by [`MIN_REQUEST_GAP`] across the process so that a burst of
//! seconds charts cannot exhaust the IP's weight. `m` means "the buyer is
//! the maker", so `m=true` is a sell aggressor. Each record aggregates the
//! fills of one taker order at one price, so seconds bars carry no trade
//! count. The stream answers `LIST_SUBSCRIPTIONS`, which serves as the
//! heartbeat that proves delivery in quiet markets. Spot symbols have no
//! seconds bars, as in Python.
//! [Aggregate trades](https://developers.binance.com/docs/derivatives/usds-margined-futures/market-data/rest-api/Compressed-Aggregate-Trades-List)

use crate::{
    binance::{Binance, perpetual},
    http::{self, MAX_RESPONSE_BYTES},
    normalize::exact_decimal,
    trade_paging::suffix_by_chunks,
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Instrument, Venue};
use joseph_market_core::{
    MarketError,
    seconds::{TradeFrame, TradeFrames, TradePort, TradeSupport},
    trades::{AggressorSide, Trade, TradeCoverage, coverage_from_prefix},
};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;
use tokio::{sync::Mutex, time::Instant};

/// Rows of one `aggTrades` request (the endpoint's maximum).
const MAX_AGG_TRADES: usize = 1_000;
/// Longest `aggTrades` window: `endTime - startTime` must be under an hour.
const AGG_WINDOW_MS: u64 = 3_600_000 - 1;
/// History `aggTrades` serves (48 hours) less a minute of margin.
const AGG_HISTORY_MS: u64 = 48 * 3_600_000 - 60_000;
/// REST requests per trade-history call, as in Python.
const MAX_PAGES: u32 = 5;
/// Shortest gap between two `aggTrades` requests of this process.
const MIN_REQUEST_GAP: Duration = Duration::from_millis(250);
/// Heartbeat sent on the trade stream and its period.
const HEARTBEAT: (&str, Duration) = (
    r#"{"method":"LIST_SUBSCRIPTIONS","id":2}"#,
    Duration::from_secs(5),
);
/// Longest silence tolerated on the trade stream.
const IDLE: Duration = Duration::from_secs(30);

/// Time of the latest `aggTrades` request, shared by every Binance adapter.
static LAST_REQUEST: Mutex<Option<Instant>> = Mutex::const_new(None);

/// One aggregate trade of the REST history or the stream.
#[derive(Deserialize)]
struct AggTrade {
    /// Aggregate trade ID.
    a: u64,
    /// Price.
    p: String,
    /// Quantity.
    q: String,
    /// Trade time in epoch milliseconds.
    #[serde(rename = "T")]
    time: u64,
    /// True when the buyer is the maker, so the seller was the aggressor.
    m: bool,
}

impl AggTrade {
    /// Converts the record received at `now_ms`, or returns Unavailable for
    /// prices or quantities outside the decimal format.
    fn trade(self, now_ms: u64) -> Result<Trade, MarketError> {
        Ok(Trade {
            trade_id: self.a.to_string(),
            ts_ms: self.time,
            received_at_ms: now_ms,
            price: exact_decimal(&self.p)?,
            quantity: exact_decimal(&self.q)?,
            quote_quantity: None,
            side: if self.m {
                AggressorSide::Sell
            } else {
                AggressorSide::Buy
            },
            aggregated: true,
        })
    }
}

/// Parses one stream `frame` of `symbol` received at `now_ms`: its trade,
/// none for acknowledgements, heartbeat replies and other symbols, or
/// Malformed for a frame that does not parse.
pub(crate) fn parse_frame(frame: &str, symbol: &str, now_ms: u64) -> TradeFrame {
    let Ok(message) = serde_json::from_str::<Value>(frame) else {
        return TradeFrame::Malformed;
    };
    if !message.is_object()
        || message.get("e").and_then(Value::as_str) != Some("aggTrade")
        || message.get("s").and_then(Value::as_str) != Some(symbol)
    {
        return TradeFrame::Trades(Vec::new());
    }
    match serde_json::from_value::<AggTrade>(message).map(|row| row.trade(now_ms)) {
        Ok(Ok(trade)) => TradeFrame::Trades(vec![trade]),
        _ => TradeFrame::Malformed,
    }
}

impl Binance {
    /// Requests the `aggTrades` of `symbol` in `[start, end)` and returns
    /// their prefix coverage, complete when fewer than 1,000 rows came back.
    async fn agg_trades(
        &self,
        symbol: &str,
        start: u64,
        end: u64,
    ) -> Result<TradeCoverage, MarketError> {
        {
            let mut last = LAST_REQUEST.lock().await;
            if let Some(at) = *last {
                tokio::time::sleep_until(at + MIN_REQUEST_GAP).await;
            }
            *last = Some(Instant::now());
        }
        let url = format!(
            "{}/fapi/v1/aggTrades",
            self.endpoints.perpetual_rest.trim_end_matches('/')
        );
        let request = self.http.get(&url).query(&[
            ("symbol", symbol.to_owned()),
            ("startTime", start.to_string()),
            ("endTime", (end - 1).to_string()),
            ("limit", MAX_AGG_TRADES.to_string()),
        ]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        if !(200..300).contains(&reply.status) {
            return Err(MarketError::Unavailable);
        }
        let rows: Vec<AggTrade> =
            serde_json::from_slice(&reply.body).map_err(|_| MarketError::Unavailable)?;
        let complete = rows.len() < MAX_AGG_TRADES;
        let now = self.clock.now_ms();
        let trades = rows
            .into_iter()
            .map(|row| row.trade(now))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(coverage_from_prefix(trades, start, end, complete))
    }
}

impl TradePort for Binance {
    /// Builds seconds bars of USDⓈ-M perpetuals from aggregate trades with
    /// a REST history; spot symbols have none.
    fn trade_support(&self, instrument: &Instrument) -> Option<TradeSupport> {
        perpetual(instrument).ok().filter(|perp| *perp)?;
        Some(TradeSupport {
            venue: Venue::Binance,
            history: true,
            max_pages: MAX_PAGES,
            replays_recent: false,
            buy_volume_method: None,
        })
    }

    /// Collects the newest complete aggregate trades of `[start_ms, end_ms)`,
    /// never older than the 48 hours the endpoint serves.
    fn trade_history(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        max_pages: u32,
    ) -> BoxFuture<'_, Result<TradeCoverage, MarketError>> {
        let symbol = instrument.venue_market_id().to_owned();
        let valid = perpetual(instrument);
        Box::pin(async move {
            if !valid? {
                return Err(MarketError::InvalidRequest(
                    "Binance spot has no seconds bars",
                ));
            }
            let oldest = self.clock.now_ms().saturating_sub(AGG_HISTORY_MS);
            if end_ms <= oldest {
                return Ok(TradeCoverage::empty(end_ms));
            }
            suffix_by_chunks(
                |start, end| self.agg_trades(&symbol, start, end),
                start_ms.max(oldest),
                end_ms,
                max_pages,
                AGG_WINDOW_MS,
            )
            .await
        })
    }

    /// Opens the `<symbol>@aggTrade` stream with its heartbeat.
    fn connect_trades(
        &self,
        instrument: &Instrument,
    ) -> BoxFuture<'_, Result<TradeFrames, MarketError>> {
        let symbol = instrument.venue_market_id().to_owned();
        let valid = perpetual(instrument);
        Box::pin(async move {
            if !valid? {
                return Err(MarketError::InvalidRequest(
                    "Binance spot has no seconds bars",
                ));
            }
            let url = format!(
                "{}/{}@aggTrade",
                self.endpoints.perpetual_ws.trim_end_matches('/'),
                symbol.to_ascii_lowercase()
            );
            let frames = ws::open(ws::Channel {
                url,
                subscribe: None,
                keepalive: Some(HEARTBEAT),
                idle: IDLE,
            })
            .await?;
            let clock = self.clock.clone();
            let trades: TradeFrames =
                Box::pin(frames.map(move |frame| {
                    frame.map(|text| parse_frame(&text, &symbol, clock.now_ms()))
                }));
            Ok(trades)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    /// Reads the aggressor from `m`, ignores acknowledgements and other
    /// symbols and flags a broken trade frame.
    #[test]
    fn parses_stream_frames() {
        let frame = r#"{"e":"aggTrade","E":1,"s":"BTCUSDT","a":42,"p":"50000.10","q":"0.010","f":1,"l":2,"T":1795277520123,"m":true}"#;
        let TradeFrame::Trades(trades) = parse_frame(frame, "BTCUSDT", 9) else {
            panic!("trade frame");
        };
        assert_eq!(trades[0].trade_id, "42");
        assert_eq!(trades[0].side, AggressorSide::Sell);
        assert_eq!(trades[0].price, Decimal::new(500001, 1));
        assert!(trades[0].aggregated);
        assert!(matches!(
            parse_frame(r#"{"result":["btcusdt@aggtrade"],"id":2}"#, "BTCUSDT", 9),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        assert!(matches!(
            parse_frame(&frame.replace("BTCUSDT", "ETHUSDT"), "BTCUSDT", 9),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        assert!(matches!(
            parse_frame(r#"{"e":"aggTrade","s":"BTCUSDT","a":1}"#, "BTCUSDT", 9),
            TradeFrame::Malformed
        ));
        assert!(matches!(
            parse_frame("{", "BTCUSDT", 9),
            TradeFrame::Malformed
        ));
    }
}
