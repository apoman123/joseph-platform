// SPDX-License-Identifier: MIT
//! Alpaca extended-hours prices for US stocks and ETFs: the port of the
//! Python service's `market_data/adapters/alpaca/extended_hours.py`.
//!
//! The latest pre-market, regular-session and post-market price of a
//! symbol, each with its change against the previous close (pre-market
//! and regular) or the regular close (post-market), an `as_of_utc` stamp
//! and the derived `market_state`. Alpaca's consolidated tape carries
//! the extended-hours prints: the snapshot's `latestTrade` answers a
//! window whenever it falls inside one; only then does the block fall
//! back to a trades request whose end stays [`GUARD_MS`] behind the
//! clock, because the free plan refuses SIP windows reaching into the
//! last ~15 minutes. `market_state` is derived from the New York clock
//! and the XNYS calendar; when the trading day is past the blocks
//! describe the newest session and the state is `CLOSED`.

use super::alpaca::{AlpacaFeed, AlpacaHttp, ProviderError, SOURCE};
use super::models::{ExtendedHoursQuote, PostMarketBlock, PreMarketBlock, RegularBlock};
use super::num::{change_pct, fmt_time, ny_date, ny_ms, opt_dec, rfc3339, rfc3339_ms};
use super::us_markets::UsMarketsService;
use crate::api::error::V1Error;
use jiff::civil::Date;
use joseph_market_core::calendar::{Session, XNYS};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Map, Value};

/// Consolidated feed: IEX carries no pre-market or post-market prints.
const TRADES_FEED: &str = "sip";
/// How far the clock must trail before a trades window may end: the
/// free plan refuses SIP windows reaching into the last ~15 minutes
/// (HTTP 403); 20 minutes clear that cutoff on every plan.
const GUARD_MS: u64 = 20 * 60_000;
/// Days scanned back for the newest session before `today`.
const LOOKBACK_DAYS: i64 = 10;
/// The closing-cross window folded into the post-market open (the
/// Python `us_trade_bars.CLOSING_WINDOW_MS`).
const CLOSING_WINDOW_MS: u64 = 60_000;

/// Converts a price for the JSON response without rounding (the Python
/// `_as_float`).
fn as_float(value: Option<Decimal>) -> Option<f64> {
    value.map(|value| value.to_f64().unwrap_or_default())
}

/// Picks the trading day the extended-hours blocks describe (the Python
/// `_trading_day`): `today` when it is a session day whose pre-market
/// has started, else the newest earlier session day.
///
/// # Errors
///
/// Returns 422 `MISSING_DATA` when the calendar knows no session within
/// [`LOOKBACK_DAYS`] (never happens in practice).
fn trading_day(now_ms: u64, today: Date) -> Result<(Date, Session), V1Error> {
    let pre_market_open = ny_ms(today, 4, 0).expect("New York wall clock within the calendar");
    if let Some(session) = XNYS.session(today)
        && now_ms >= pre_market_open
    {
        return Ok((today, session));
    }
    for offset in 1..=LOOKBACK_DAYS {
        let Ok(day) = today.checked_sub(jiff::Span::new().days(offset)) else {
            continue;
        };
        if let Some(session) = XNYS.session(day) {
            return Ok((day, session));
        }
    }
    Err(V1Error::missing_data(format!(
        "XNYS knows no session within {LOOKBACK_DAYS} days of {today}"
    )))
}

/// Reads the stock snapshot row of a symbol (the Python `_snapshot`):
/// the consolidated tape feed, paid `sip` when configured, the free
/// 15-minute-delayed one otherwise.
async fn snapshot_row(
    http: &dyn AlpacaHttp,
    service: &UsMarketsService,
    symbol: &str,
) -> Result<Value, ProviderError> {
    let feed = if service.feed() == AlpacaFeed::Sip {
        "sip"
    } else {
        "delayed_sip"
    };
    let payload = http
        .data_get(
            "/v2/stocks/snapshots",
            &[
                ("symbols".to_owned(), symbol.to_owned()),
                ("feed".to_owned(), feed.to_owned()),
            ],
        )
        .await?;
    let body = if payload
        .as_object()
        .is_some_and(|body| body.contains_key("snapshots"))
    {
        payload.get("snapshots").unwrap_or(&payload)
    } else {
        &payload
    };
    Ok(body
        .get(symbol)
        .filter(|row| row.is_object())
        .cloned()
        .unwrap_or_else(|| Value::Object(Map::new())))
}

/// Reads the daily closes up to and including `day`, newest last (the
/// Python `_daily_closes`): at most the last two session closes.
async fn daily_closes(
    http: &dyn AlpacaHttp,
    service: &UsMarketsService,
    symbol: &str,
    day: Date,
) -> Result<Vec<Decimal>, ProviderError> {
    let start = day
        .checked_sub(jiff::Span::new().days(LOOKBACK_DAYS))
        .map_err(|_| ProviderError::Unavailable {
            message: "the daily-bar lookback overflows the calendar".to_owned(),
        })?;
    let payload = http
        .data_get(
            &format!("/v2/stocks/{symbol}/bars"),
            &[
                ("timeframe".to_owned(), "1Day".to_owned()),
                ("feed".to_owned(), service.feed().rest_feed().to_owned()),
                ("start".to_owned(), start.to_string()),
                ("end".to_owned(), day.to_string()),
                ("limit".to_owned(), "10".to_owned()),
                ("sort".to_owned(), "asc".to_owned()),
            ],
        )
        .await?;
    let closes: Vec<Decimal> =
        payload
            .get("bars")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |bars| {
                bars.iter()
                    .filter_map(|row| opt_dec(row.get("c")))
                    .collect()
            });
    let len = closes.len();
    Ok(closes[len.saturating_sub(2)..].to_vec())
}

/// A tape trade reduced to its price and instant.
type TapeTrade = (Option<Decimal>, Option<u64>);

/// Reads the newest trade of `[start, stop)` from the tape (the Python
/// `_last_trade`); an empty window reads nothing.
async fn last_trade(
    http: &dyn AlpacaHttp,
    symbol: &str,
    start_ms: u64,
    stop_ms: u64,
) -> Result<Option<TapeTrade>, ProviderError> {
    if stop_ms <= start_ms {
        return Ok(None);
    }
    let payload = http
        .data_get(
            &format!("/v2/stocks/{symbol}/trades"),
            &[
                ("feed".to_owned(), TRADES_FEED.to_owned()),
                ("start".to_owned(), rfc3339(start_ms)),
                ("end".to_owned(), rfc3339(stop_ms - 1)),
                ("limit".to_owned(), "1".to_owned()),
                ("sort".to_owned(), "desc".to_owned()),
            ],
        )
        .await?;
    let Some(trade) = payload
        .get("trades")
        .and_then(Value::as_array)
        .and_then(|trades| trades.first())
    else {
        return Ok(None);
    };
    let price = opt_dec(trade.get("p"));
    let instant = trade
        .get("t")
        .and_then(serde_json::Value::as_str)
        .and_then(rfc3339_ms);
    Ok(Some((price, instant)))
}

/// Derives the market state from the New York clock (the Python
/// `_market_state`): `PRE`, `REGULAR`, `POST` or `CLOSED`.
fn market_state(now_ms: u64, day: Date, today: Date, open_ms: u64, close_ms: u64) -> String {
    if day != today {
        return "CLOSED".to_owned();
    }
    if now_ms < open_ms {
        return "PRE".to_owned();
    }
    if now_ms < close_ms {
        return "REGULAR".to_owned();
    }
    let post_end = ny_ms(day, 20, 0).expect("New York wall clock within the calendar");
    if now_ms <= post_end {
        return "POST".to_owned();
    }
    "CLOSED".to_owned()
}

/// Selects the snapshot's latest print when it falls in a window (the
/// Python `_window_trade`).
fn window_trade(
    latest_ts: Option<u64>,
    latest_price: Option<Decimal>,
    start_ms: u64,
    stop_ms: Option<u64>,
) -> Option<TapeTrade> {
    let latest_ts = latest_ts?;
    if latest_ts < start_ms {
        return None;
    }
    if stop_ms.is_some_and(|stop| latest_ts >= stop) {
        return None;
    }
    Some((latest_price, Some(latest_ts)))
}

impl UsMarketsService {
    /// Returns the pre-market, regular and post-market prices of a
    /// symbol (the Python `extended_hours`).
    ///
    /// # Errors
    ///
    /// Returns 422 `MISSING_DATA` when the calendar knows no session
    /// and the provider failures of the Alpaca reads as 503/429.
    pub async fn extended_hours(&self, symbol: &str) -> Result<ExtendedHoursQuote, V1Error> {
        let underlying = symbol.trim().to_uppercase();
        let now_ms = self.clock.now_ms();
        let today = ny_date(now_ms).expect("valid service clock");
        let (day, session) = trading_day(now_ms, today)?;
        let open_ms = session.open_ms;
        let close_ms = session.close_ms;
        let snapshot = snapshot_row(self.http.as_ref(), self, &underlying)
            .await
            .map_err(|err| err.to_v1())?;
        let latest = snapshot.get("latestTrade").and_then(Value::as_object);
        let daily = snapshot.get("dailyBar").and_then(Value::as_object);
        let previous = snapshot.get("prevDailyBar").and_then(Value::as_object);
        let mut previous_close = previous.and_then(|row| opt_dec(row.get("c")));
        let latest_price = latest.and_then(|row| opt_dec(row.get("p")));
        let latest_ts = latest
            .and_then(|row| row.get("t"))
            .and_then(serde_json::Value::as_str)
            .and_then(rfc3339_ms);
        let mut regular_price = latest_price;
        let mut regular_as_of = latest_ts;
        if day == today {
            if now_ms < open_ms {
                // Pre-market started but the session has not opened yet.
                regular_price = None;
                regular_as_of = None;
            } else if now_ms >= close_ms {
                // The session is over: the daily bar carries the close.
                regular_price = daily.and_then(|row| opt_dec(row.get("c")));
                regular_as_of = regular_price.is_some().then_some(close_ms);
            }
        } else {
            // The trading day is past: read the last two daily closes.
            let closes = daily_closes(self.http.as_ref(), self, &underlying, day)
                .await
                .map_err(|err| err.to_v1())?;
            regular_price = closes.last().copied();
            if !closes.is_empty() {
                regular_as_of = Some(close_ms);
            }
            if closes.len() >= 2 {
                previous_close = Some(closes[closes.len() - 2]);
            }
        }
        // The newest consolidated print answers a window when it falls
        // inside one; otherwise a trades request reads the window, kept
        // clear of the recent SIP data the free plan refuses.
        let pre_open_ms = ny_ms(day, 4, 0).expect("New York wall clock within the calendar");
        let post_open_ms = close_ms + CLOSING_WINDOW_MS;
        let guard_ms = now_ms.saturating_sub(GUARD_MS);
        let mut pre_trade = window_trade(latest_ts, latest_price, pre_open_ms, Some(open_ms));
        if pre_trade.is_none() {
            pre_trade = last_trade(
                self.http.as_ref(),
                &underlying,
                pre_open_ms,
                open_ms.min(guard_ms),
            )
            .await
            .map_err(|err| err.to_v1())?;
        }
        let mut post_trade = window_trade(latest_ts, latest_price, post_open_ms, None);
        if post_trade.is_none() {
            post_trade = last_trade(self.http.as_ref(), &underlying, post_open_ms, guard_ms)
                .await
                .map_err(|err| err.to_v1())?;
        }
        let pre_market = pre_trade.map(|(price, ts)| PreMarketBlock {
            price: as_float(price),
            as_of_utc: ts.map(fmt_time),
            change_vs_previous_close_pct: change_pct(price, previous_close),
            reference_close: as_float(previous_close),
        });
        let regular = (regular_price.is_some()).then(|| RegularBlock {
            price: as_float(regular_price),
            as_of_utc: regular_as_of.map(fmt_time),
            change_pct: change_pct(regular_price, previous_close),
        });
        let post_market = post_trade.map(|(price, ts)| PostMarketBlock {
            price: as_float(price),
            as_of_utc: ts.map(fmt_time),
            change_vs_regular_close_pct: change_pct(price, regular_price),
        });
        Ok(ExtendedHoursQuote {
            symbol: underlying,
            currency: "USD".to_owned(),
            exchange: Value::Null,
            market_state: market_state(now_ms, day, today, open_ms, close_ms),
            previous_close: as_float(previous_close),
            pre_market,
            regular,
            post_market,
            source: SOURCE.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mirrors the Python `_change_pct` edges (shared helper).
    #[test]
    fn change_pct_edges() {
        assert_eq!(
            change_pct(Some(Decimal::new(101, 0)), Some(Decimal::new(100, 0))),
            Some(1.0)
        );
        assert_eq!(change_pct(None, Some(Decimal::ONE)), None);
        assert_eq!(change_pct(Some(Decimal::ONE), None), None);
        assert_eq!(change_pct(Some(Decimal::ONE), Some(Decimal::ZERO)), None);
        assert_eq!(
            change_pct(Some(Decimal::new(68857, 2)), Some(Decimal::new(69743, 2))),
            Some(-1.27)
        );
    }

    /// Formats instants the way TradingMCP published them.
    #[test]
    fn fmt_time_matches_tradingmcp() {
        let ms = rfc3339_ms("2026-12-15T21:19:54Z").unwrap();
        assert_eq!(fmt_time(ms), "2026-12-15 21:19 UTC");
    }

    /// The post-market window starts one minute after the close.
    #[test]
    fn closing_window_is_a_minute() {
        assert_eq!(CLOSING_WINDOW_MS, 60_000);
        assert_eq!(GUARD_MS, 1_200_000);
    }
}
