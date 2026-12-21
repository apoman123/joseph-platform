// SPDX-License-Identifier: MIT
//! Keyless CoinGecko coin markets, ported from the Python adapter
//! `market_data/adapters/coingecko.py`.
//!
//! `/api/v3/coins/markets` lists coins by market capitalization with
//! price, fully diluted valuation, 24-hour volume, high and low, and price
//! changes over 1h, 24h, 7d, 30d and 1y. Categories select stablecoins and
//! DeFi. The keyless plan allows only a few requests per minute, so a
//! rate-limit answer blocks further requests for a back-off period.

use super::cache::HeatmapError;
use futures_util::future::BoxFuture;
use jiff::Timestamp;
use rust_decimal::Decimal;
use std::{
    collections::BTreeMap,
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// The CoinGecko API origin, as the Python adapter's `API_URL`.
pub const API_URL: &str = "https://api.coingecko.com";
/// Coins per page, the API maximum (`PER_PAGE` of the Python adapter).
pub const PER_PAGE: u32 = 250;
/// Pause after HTTP 429 before the next request (`BACKOFF_MS` of the
/// Python adapter).
pub const BACKOFF_MS: u64 = 90_000;
/// The stablecoin category id of the Python adapter.
pub const STABLECOINS: &str = "stablecoins";
/// The DeFi category id of the Python adapter.
pub const DEFI: &str = "decentralized-finance-defi";

/// One coin market row in USD (Python's `Coin`).
#[derive(Clone, Debug, PartialEq)]
pub struct Coin {
    /// CoinGecko id, e.g. `bitcoin`.
    pub id: String,
    /// Upper-case ticker, e.g. `BTC`.
    pub symbol: String,
    /// Coin name, the id when the row has none.
    pub name: String,
    /// Current price, or None.
    pub price: Option<Decimal>,
    /// Market capitalization, or None when zero or missing.
    pub market_cap: Option<Decimal>,
    /// Fully diluted valuation, or None.
    pub fd_market_cap: Option<Decimal>,
    /// 24-hour volume in USD, or None.
    pub volume: Option<Decimal>,
    /// 24-hour high, or None.
    pub high_24h: Option<Decimal>,
    /// 24-hour low, or None.
    pub low_24h: Option<Decimal>,
    /// Percentage change by window (`1h`, `24h`, `7d`, `30d`, `1y`);
    /// missing windows are absent.
    pub changes: BTreeMap<String, Decimal>,
    /// CoinGecko update time, UTC epoch milliseconds, or None.
    pub as_of_ms: Option<u64>,
}

/// Reads coin markets from one configured CoinGecko source; the seam the
/// service and its tests inject (Python's `CoinGeckoSource`).
pub trait CoinSource: Send + Sync {
    /// Downloads coins by market capitalization, largest first; `category`
    /// selects a CoinGecko category and `pages` the number of `PER_PAGE`
    /// pages to read at most.
    fn markets<'a>(
        &'a self,
        category: Option<&'a str>,
        pages: u32,
    ) -> BoxFuture<'a, Result<Vec<Coin>, HeatmapError>>;

    /// Closes an owned client.
    fn close(&self) -> BoxFuture<'_, ()>;
}

/// Keyless CoinGecko coin markets with the Python adapter's rate-limit
/// back-off: a 429 blocks further requests for [`BACKOFF_MS`] instead of
/// hammering the keyless plan.
pub struct CoinGeckoCoins {
    /// HTTP client for the CoinGecko origin.
    client: reqwest::Client,
    /// Service clock deciding the back-off.
    clock: Arc<dyn joseph_market_core::Clock>,
    /// UTC millisecond time until which requests are blocked.
    blocked_until: AtomicU64,
}

impl CoinGeckoCoins {
    /// Creates the source over the public CoinGecko API, timed by `clock`.
    pub fn new(clock: Arc<dyn joseph_market_core::Clock>) -> Self {
        Self {
            client: reqwest::Client::new(),
            clock,
            blocked_until: AtomicU64::new(0),
        }
    }
}

impl CoinSource for CoinGeckoCoins {
    /// Downloads coins by market capitalization; a 429 arms the back-off,
    /// any other failure is an unavailable source.
    fn markets<'a>(
        &'a self,
        category: Option<&'a str>,
        pages: u32,
    ) -> BoxFuture<'a, Result<Vec<Coin>, HeatmapError>> {
        Box::pin(async move {
            let mut coins: Vec<Coin> = Vec::new();
            for page in 1..=pages {
                if self.clock.now_ms() < self.blocked_until.load(Ordering::SeqCst) {
                    return Err(HeatmapError(
                        "coingecko rate limit: backing off before the next request".to_owned(),
                    ));
                }
                let mut url = reqwest::Url::parse(&format!("{API_URL}/api/v3/coins/markets"))
                    .map_err(|err| HeatmapError(err.to_string()))?;
                {
                    let mut pairs = vec![
                        ("vs_currency".to_owned(), "usd".to_owned()),
                        ("order".to_owned(), "market_cap_desc".to_owned()),
                        ("per_page".to_owned(), PER_PAGE.to_string()),
                        ("page".to_owned(), page.to_string()),
                        (
                            "price_change_percentage".to_owned(),
                            "1h,24h,7d,30d,1y".to_owned(),
                        ),
                    ];
                    if let Some(category) = category {
                        pairs.push(("category".to_owned(), category.to_owned()));
                    }
                    url.query_pairs_mut().extend_pairs(pairs);
                }
                let response = self
                    .client
                    .get(url)
                    .send()
                    .await
                    .map_err(|err| HeatmapError(err.to_string()))?;
                if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
                    self.blocked_until
                        .store(self.clock.now_ms() + BACKOFF_MS, Ordering::SeqCst);
                    return Err(HeatmapError(
                        "coingecko rate limit: backing off before the next request".to_owned(),
                    ));
                }
                if !response.status().is_success() {
                    return Err(HeatmapError(format!(
                        "coingecko returned HTTP {}",
                        response.status().as_u16()
                    )));
                }
                let payload: serde_json::Value = response
                    .json()
                    .await
                    .map_err(|err| HeatmapError(err.to_string()))?;
                let rows = parse_markets(&payload)?;
                let short = rows.len() < PER_PAGE as usize;
                coins.extend(rows);
                if short {
                    break;
                }
            }
            Ok(coins)
        })
    }

    /// CoinGecko owns no persistent resources; present for the trait.
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Parses a `coins/markets` page the way the Python adapter does: rows
/// without an `id` are skipped, symbols are upper-cased and only positive
/// amounts are kept.
pub fn parse_markets(payload: &serde_json::Value) -> Result<Vec<Coin>, HeatmapError> {
    let Some(rows) = payload.as_array() else {
        return Err(HeatmapError("coingecko returned no market list".to_owned()));
    };
    let mut coins = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let mut changes = BTreeMap::new();
        for window in ["1h", "24h", "7d", "30d", "1y"] {
            let key = format!("price_change_percentage_{window}_in_currency");
            let mut value = number(row.get(key.as_str()));
            if value.is_none() && window == "24h" {
                value = number(row.get("price_change_percentage_24h"));
            }
            if let Some(value) = value {
                changes.insert(window.to_owned(), value);
            }
        }
        coins.push(Coin {
            id: id.to_owned(),
            symbol: row
                .get("symbol")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_uppercase(),
            name: row
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(id)
                .to_owned(),
            price: positive(row.get("current_price")),
            market_cap: positive(row.get("market_cap")),
            fd_market_cap: positive(row.get("fully_diluted_valuation")),
            volume: positive(row.get("total_volume")),
            high_24h: positive(row.get("high_24h")),
            low_24h: positive(row.get("low_24h")),
            changes,
            as_of_ms: iso_ms(row.get("last_updated")),
        });
    }
    Ok(coins)
}

/// Parses a JSON number as a decimal, reading numbers through their
/// serialized text so no binary floating point slips in (Python's
/// `decimals.to_decimal(str(value))`).
fn number(value: Option<&serde_json::Value>) -> Option<Decimal> {
    let value = value?;
    if value.is_boolean() {
        return None;
    }
    let text = match value {
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::String(text) => text.clone(),
        _ => return None,
    };
    Decimal::from_str(&text).ok()
}

/// Parses a positive amount: a number above zero, everything else None
/// (Python's `_positive`).
fn positive(value: Option<&serde_json::Value>) -> Option<Decimal> {
    number(value).filter(|value| *value > Decimal::ZERO)
}

/// Parses an ISO 8601 UTC timestamp such as `2026-11-28T09:13:50.000Z`
/// into UTC epoch milliseconds, or None when it does not parse (Python's
/// `_iso_ms`).
fn iso_ms(value: Option<&serde_json::Value>) -> Option<u64> {
    let text = value?.as_str()?;
    let stamp = Timestamp::from_str(text).ok()?;
    u64::try_from(stamp.as_millisecond()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Parses a markets page keeping ids, windows and positive amounts.
    #[test]
    fn parses_market_pages() {
        let payload = json!([
            {
                "id": "bitcoin", "symbol": "btc", "name": "Bitcoin",
                "current_price": 95000.5, "market_cap": 1_800_000_000_000i64,
                "fully_diluted_valuation": 1_900_000_000_000i64,
                "total_volume": 40_000_000_000i64, "high_24h": 96_000, "low_24h": 93_000,
                "price_change_percentage_24h_in_currency": 2.5,
                "price_change_percentage_1h_in_currency": -1.25,
                "last_updated": "2026-11-28T09:13:50.000Z"
            },
            { "id": "no-amounts", "symbol": "na" },
            { "symbol": "noid" },
        ]);
        let coins = parse_markets(&payload).unwrap();
        assert_eq!(coins.len(), 2);
        assert_eq!(coins[0].id, "bitcoin");
        assert_eq!(coins[0].symbol, "BTC");
        assert_eq!(coins[0].name, "Bitcoin");
        assert_eq!(coins[0].market_cap, Decimal::from_str("1800000000000").ok());
        assert_eq!(
            coins[0].changes.get("24h").copied(),
            Some(Decimal::from_str("2.5").unwrap())
        );
        assert_eq!(coins[0].as_of_ms, Some(1_795_857_230_000));
        assert_eq!(
            coins[1].name, "no-amounts",
            "the id names a coin without one"
        );
        assert!(parse_markets(&json!({ "no": "list" })).is_err());
    }

    /// Reads the 24-hour change fallback key and negative changes.
    #[test]
    fn keeps_negative_changes_and_fallbacks() {
        let payload = json!([{
            "id": "x",
            "price_change_percentage_24h": -3.5
        }]);
        let coins = parse_markets(&payload).unwrap();
        assert_eq!(
            coins[0].changes.get("24h").copied(),
            Some(Decimal::from_str("-3.5").unwrap())
        );
    }
}
