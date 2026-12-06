// SPDX-License-Identifier: MIT
//! Lighter perpetual snapshots, as the Python adapter builds them.
//!
//! A snapshot reads the market's `orderBookDetails` row, its best resting
//! orders (`orderBookOrders` with one order per side) and the last settled
//! hourly `fundings` row of the past six hours. Prices and sizes the venue
//! sends as floats are rounded half-even to its published decimals, and the
//! funding rate (a percentage) becomes a fraction, negative for `short`.
//! The market index comes from `orderBooks`, cached for an hour.
//! [Lighter API](https://docs.lighter.xyz/api)

use crate::{
    binance_ticker::{decimal, integer_or, json_reply, optional_decimal},
    http::{self, MAX_RESPONSE_BYTES},
    lighter_book::{parse_markets, parse_snapshot},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{FeedState, Instrument, MarketType, Venue};
use joseph_market_core::{
    Clock, MarketError,
    snapshot::{Funding, FundingKind, MarketSnapshot, OpenInterest, SnapshotPort},
};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

/// Provenance of every Lighter snapshot field.
const SOURCE: &str = "lighter.rest";
/// Decimals of USDC, the quote asset.
const QUOTE_DECIMALS: u32 = 6;
/// Decimals of the 24-hour price change.
const CHANGE_DECIMALS: u32 = 4;
/// Price decimals when the detail row publishes none.
const DEFAULT_PRICE_DECIMALS: u64 = 6;
/// Size decimals when the detail row publishes none.
const DEFAULT_SIZE_DECIMALS: u64 = 8;
/// One hour in milliseconds.
const HOUR_MS: u64 = 3_600_000;
/// Hours of settled funding searched for the latest rate.
const FUNDING_HOURS: u64 = 6;
/// Age after which the market catalog is reloaded.
const CATALOG_TTL_MS: u64 = 3_600_000;
/// Age after which an unknown symbol triggers a catalog reload.
const UNKNOWN_RELOAD_MS: u64 = 60_000;
/// Longest accepted order-book symbol.
const MAX_SYMBOL_LEN: usize = 32;

/// Public Lighter REST origin.
#[derive(Clone)]
pub struct LighterTickerEndpoints {
    /// HTTP origin serving `/api/v1/*`.
    pub rest: String,
}

impl Default for LighterTickerEndpoints {
    /// Uses the public mainnet origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://mainnet.zklighter.elliot.ai".into(),
        }
    }
}

/// Market indexes by symbol and their load time.
struct Catalog {
    /// UTC epoch milliseconds of the load.
    loaded_ms: u64,
    /// Market index keyed by symbol.
    markets: HashMap<String, u64>,
}

/// Builds Lighter snapshots from market details, orders and fundings.
pub struct LighterTicker {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: LighterTickerEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Cached market catalog.
    catalog: Mutex<Option<Catalog>>,
}

/// Returns the order-book symbol of a Lighter perpetual, or InvalidRequest.
fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    if instrument.venue() == Venue::Lighter
        && instrument.market_type() == MarketType::Perp
        && !id.is_empty()
        && id.len() <= MAX_SYMBOL_LEN
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest("invalid Lighter market ID"))
    }
}

impl LighterTicker {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: LighterTickerEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
            catalog: Mutex::new(None),
        })
    }

    /// Sends `GET /api/v1/{path}` with `query`.
    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<http::Reply, MarketError> {
        let url = format!(
            "{}/api/v1/{path}",
            self.endpoints.rest.trim_end_matches('/')
        );
        http::send(self.http.get(url).query(query), MAX_RESPONSE_BYTES).await
    }

    /// Returns the market index of `symbol`, loading the catalog when it is
    /// absent or an hour old, or (after a minute) lacks the symbol. An
    /// unlisted symbol returns InvalidRequest.
    async fn market_id(&self, symbol: &str) -> Result<u64, MarketError> {
        let now = self.clock.now_ms();
        let cached = {
            let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
            catalog.as_ref().and_then(|loaded| {
                let age = now.saturating_sub(loaded.loaded_ms);
                match loaded.markets.get(symbol) {
                    Some(id) if age < CATALOG_TTL_MS => Some(Some(*id)),
                    None if age < UNKNOWN_RELOAD_MS => Some(None),
                    _ => None,
                }
            })
        };
        let found = match cached {
            Some(found) => found,
            None => {
                let reply = self.get("orderBooks", &[]).await?;
                let markets = parse_markets(reply.status, &reply.body)?;
                let found = markets.get(symbol).copied();
                *self.catalog.lock().unwrap_or_else(PoisonError::into_inner) = Some(Catalog {
                    loaded_ms: now,
                    markets,
                });
                found
            }
        };
        found.ok_or(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        ))
    }

    /// Returns the first detail row of market `id`, or None without one.
    async fn details(&self, id: u64) -> Result<Option<Value>, MarketError> {
        let reply = self
            .get("orderBookDetails", &[("market_id", id.to_string())])
            .await?;
        let body = json_reply(reply.status, &reply.body)?;
        Ok(body["order_book_details"]
            .as_array()
            .and_then(|rows| rows.first())
            .cloned())
    }

    /// Returns the best bid and ask among one resting order per side.
    async fn top(&self, id: u64) -> Result<(Option<Decimal>, Option<Decimal>), MarketError> {
        let reply = self
            .get(
                "orderBookOrders",
                &[("market_id", id.to_string()), ("limit", "1".into())],
            )
            .await?;
        let book = parse_snapshot(reply.status, &reply.body, self.clock.now_ms())?;
        Ok((
            book.bids.iter().map(|level| level.0).max(),
            book.asks.iter().map(|level| level.0).min(),
        ))
    }

    /// Returns the last hourly funding settled in the past six hours.
    async fn funding(
        &self,
        instrument: &Instrument,
        id: u64,
        now_ms: u64,
    ) -> Result<Option<Funding>, MarketError> {
        let reply = self
            .get(
                "fundings",
                &[
                    ("market_id", id.to_string()),
                    ("resolution", "1h".into()),
                    (
                        "start_timestamp",
                        now_ms.saturating_sub(FUNDING_HOURS * HOUR_MS).to_string(),
                    ),
                    ("end_timestamp", now_ms.to_string()),
                    ("count_back", FUNDING_HOURS.to_string()),
                ],
            )
            .await?;
        let body = json_reply(reply.status, &reply.body)?;
        let mut latest: Option<(u64, &Value)> = None;
        for row in body["fundings"].as_array().into_iter().flatten() {
            let at = integer_or(&row["timestamp"], u64::MAX)?;
            if at == u64::MAX {
                return Err(MarketError::Unavailable);
            }
            // Python sorts stably by time and keeps the last row.
            if latest.is_none_or(|(newest, _)| at >= newest) {
                latest = Some((at, row));
            }
        }
        latest
            .map(|(seconds, row)| funding(instrument, seconds, row, now_ms))
            .transpose()
    }

    /// Builds the snapshot of `instrument`.
    async fn fetch(&self, instrument: &Instrument) -> Result<MarketSnapshot, MarketError> {
        let id = self.market_id(symbol(instrument)?).await?;
        let now = self.clock.now_ms();
        let (details, (bid, ask), funding) = futures_util::try_join!(
            self.details(id),
            self.top(id),
            self.funding(instrument, id, now),
        )?;
        let details = details.ok_or(MarketError::DataError("no Lighter market details"))?;
        snapshot(instrument, &details, bid, ask, funding, self.clock.now_ms())
    }
}

impl SnapshotPort for LighterTicker {
    /// Returns the snapshot of a listed perpetual.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Converts a settled `fundings` `row` at `seconds` to a funding received at
/// `now_ms`: the percentage rate becomes a fraction, negative for `short`.
fn funding(
    instrument: &Instrument,
    seconds: u64,
    row: &Value,
    now_ms: u64,
) -> Result<Funding, MarketError> {
    let mut rate = decimal(&row["rate"])? / Decimal::ONE_HUNDRED;
    let direction = row["direction"].as_str().unwrap_or("long");
    if direction.eq_ignore_ascii_case("short") {
        rate = -rate;
    }
    let settled = seconds.checked_mul(1_000).ok_or(MarketError::Unavailable)?;
    Ok(Funding {
        instrument: instrument.clone(),
        rate,
        interval_hours: 1.0,
        kind: FundingKind::Settled,
        effective_time_ms: settled,
        next_funding_ms: Some(settled + HOUR_MS),
        source: SOURCE.to_owned(),
        as_of_ms: now_ms,
    })
}

/// Rounds `value` half-even to `places` decimals, like Python's `quantize`.
fn quantize(value: Decimal, places: u64) -> Result<Decimal, MarketError> {
    let places = u32::try_from(places).map_err(|_| MarketError::Unavailable)?;
    Ok(value.round_dp_with_strategy(places, RoundingStrategy::MidpointNearestEven))
}

/// Returns the integer `field` of `detail`, or `default` when it is absent.
fn decimals(detail: &Value, field: &str, default: u64) -> Result<u64, MarketError> {
    match detail.get(field) {
        None => Ok(default),
        Some(value) => integer_or(value, u64::MAX)
            .ok()
            .filter(|places| *places != u64::MAX)
            .ok_or(MarketError::Unavailable),
    }
}

/// Assembles the snapshot of `instrument` from its `detail` row, the best
/// `bid` and `ask`, and the latest `funding`, received at `now_ms`.
fn snapshot(
    instrument: &Instrument,
    detail: &Value,
    bid: Option<Decimal>,
    ask: Option<Decimal>,
    funding: Option<Funding>,
    now_ms: u64,
) -> Result<MarketSnapshot, MarketError> {
    let fallback_price = decimals(detail, "supported_price_decimals", DEFAULT_PRICE_DECIMALS)?;
    let price_decimals = decimals(detail, "price_decimals", fallback_price)?;
    let mark = optional_decimal(&detail["mark_price"])?;
    let last = optional_decimal(&detail["last_trade_price"])?
        .map(|last| quantize(last, price_decimals))
        .transpose()?;
    let open_interest = match (
        optional_decimal(&detail["open_interest_usd"])?,
        optional_decimal(&detail["open_interest"])?,
    ) {
        (Some(notional), Some(base)) => Some(OpenInterest {
            instrument: instrument.clone(),
            base_quantity: quantize(
                base,
                decimals(detail, "size_decimals", DEFAULT_SIZE_DECIMALS)?,
            )?,
            notional_usd: notional,
            mark_price: mark,
            source: SOURCE.to_owned(),
            as_of_ms: now_ms,
        }),
        _ => None,
    };
    let turnover = match detail.get("daily_quote_token_volume") {
        None | Some(Value::Null) => None,
        Some(value) => Some(quantize(decimal(value)?, u64::from(QUOTE_DECIMALS))?),
    };
    Ok(MarketSnapshot {
        instrument: instrument.clone(),
        feed_state: FeedState::Live,
        source: SOURCE.to_owned(),
        as_of_ms: now_ms,
        last,
        mark,
        index: optional_decimal(&detail["index_price"])?,
        best_bid: bid,
        best_ask: ask,
        turnover_24h_quote: turnover,
        volume_24h_base: optional_decimal(&detail["daily_base_token_volume"])?,
        change_24h_pct: optional_decimal(&detail["daily_price_change"])?
            .map(|change| quantize(change, u64::from(CHANGE_DECIMALS)))
            .transpose()?,
        funding,
        open_interest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        binance_ticker::goldens::{self, Fixed},
        snapshot_fixtures,
    };

    /// Replays the Python goldens through a local Lighter server.
    #[tokio::test]
    async fn replays_python_goldens() {
        for (name, case) in snapshot_fixtures::cases("lighter") {
            let (base, server) = snapshot_fixtures::serve(&case).await;
            let ticker = LighterTicker::new(
                LighterTickerEndpoints { rest: base },
                Arc::new(Fixed(case["now_ms"].as_u64().unwrap())),
            )
            .unwrap();
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            goldens::check(&name, &case, ticker.snapshot(&instrument).await);
            server.abort();
        }
    }

    /// Validates order-book symbols.
    #[test]
    fn validates_symbols() {
        assert_eq!(symbol(&"lighter:perp:BTC".parse().unwrap()).unwrap(), "BTC");
        for id in ["lighter:spot:BTC", "binance:perp:BTC"] {
            assert!(symbol(&id.parse().unwrap()).is_err());
        }
    }

    /// Rounds half-even and negates short funding.
    #[test]
    fn quantizes_and_signs() {
        assert_eq!(
            quantize("1.09405".parse().unwrap(), 4).unwrap().to_string(),
            "1.0940"
        );
        let row = serde_json::json!({"rate": "0.0030", "direction": "Short"});
        let funding = funding(&"lighter:perp:BTC".parse().unwrap(), 10, &row, 0).unwrap();
        assert_eq!(funding.rate.normalize().to_string(), "-0.00003");
        assert_eq!(funding.next_funding_ms, Some(3_610_000));
    }
}
