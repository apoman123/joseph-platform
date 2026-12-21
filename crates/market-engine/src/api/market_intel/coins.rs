// SPDX-License-Identifier: MIT

//! The production CoinGecko global-summary client behind the Bitcoin
//! pulse: the keyless `/api/v3/global` reader that mirrors the Python
//! `coingecko.CoinGeckoSource` global path, including its 429 back-off
//! and its exact parsing rules.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::future::BoxFuture;
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;

use super::pulse::{GlobalMarketSummary, GlobalMarkets};

/// The public CoinGecko origin (the Python adapter's constant).
const API_URL: &str = "https://api.coingecko.com";
/// Pause after HTTP 429 before the next request; the keyless plan
/// allows only a few requests per minute (the Python constant).
const BACKOFF_MS: u64 = 90_000;

/// The keyless CoinGecko global-summary reader, timed by the service
/// clock and backed off after rate-limit answers like the Python
/// `CoinGeckoSource`.
pub struct CoinGeckoGlobal {
    /// HTTP client for the CoinGecko origin.
    client: reqwest::Client,
    /// Service clock deciding the back-off.
    clock: Arc<dyn Clock>,
    /// UTC millisecond time until which requests are blocked.
    blocked_until: AtomicU64,
}

impl CoinGeckoGlobal {
    /// Creates the reader over the public CoinGecko API, timed by
    /// `clock`.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            client: reqwest::Client::new(),
            clock,
            blocked_until: AtomicU64::new(0),
        }
    }
}

impl GlobalMarkets for CoinGeckoGlobal {
    /// Downloads the global summary; a 429 arms the back-off and any
    /// other failure is an unavailable source, exactly like the Python
    /// adapter.
    fn global_market(&self) -> BoxFuture<'_, Result<GlobalMarketSummary, MarketError>> {
        Box::pin(async move {
            if self.clock.now_ms() < self.blocked_until.load(Ordering::SeqCst) {
                return Err(MarketError::RateLimited);
            }
            let response = self
                .client
                .get(format!("{API_URL}/api/v3/global"))
                .send()
                .await
                .map_err(|_| MarketError::Unavailable)?;
            if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
                self.blocked_until
                    .store(self.clock.now_ms() + BACKOFF_MS, Ordering::SeqCst);
                return Err(MarketError::RateLimited);
            }
            if !response.status().is_success() {
                return Err(MarketError::Unavailable);
            }
            let payload: serde_json::Value = response
                .json()
                .await
                .map_err(|_| MarketError::Unavailable)?;
            parse_global_summary(&payload)
        })
    }
}

/// Parses a `/api/v3/global` body the way the Python `parse_global`
/// does: a missing or non-object `data` is the unavailable source;
/// dominance, capitalization and volume figures keep only positive
/// numbers, the change figures keep any number, the coin count truncates
/// to an integer, and the update time converts from seconds to UTC epoch
/// milliseconds.
pub fn parse_global_summary(
    payload: &serde_json::Value,
) -> Result<GlobalMarketSummary, MarketError> {
    let Some(data) = payload.get("data").filter(|data| data.is_object()) else {
        return Err(MarketError::Unavailable);
    };
    Ok(GlobalMarketSummary {
        btc_dominance: positive(number(field(data.get("market_cap_percentage"), "btc"))),
        eth_dominance: positive(number(field(data.get("market_cap_percentage"), "eth"))),
        total_market_cap_usd: positive(number(field(data.get("total_market_cap"), "usd"))),
        total_market_cap_change_24h_usd: number(data.get("market_cap_change_percentage_24h_usd")),
        total_volume_usd: positive(number(field(data.get("total_volume"), "usd"))),
        volume_change_24h_usd: number(data.get("volume_change_percentage_24h_usd")),
        active_cryptocurrencies: number(data.get("active_cryptocurrencies"))
            .and_then(|count| i64::try_from(count.trunc()).ok()),
        updated_at_ms: number(data.get("updated_at"))
            .map(|seconds| (seconds * Decimal::from(1000)).trunc())
            .and_then(|millis| u64::try_from(millis).ok()),
    })
}

/// Reads one key of a possibly missing table, the Python `_field`.
fn field<'a>(table: Option<&'a serde_json::Value>, key: &str) -> Option<&'a serde_json::Value> {
    table?.get(key)
}

/// Parses one JSON value the way the Python `_number` does: strings and
/// numbers become decimals of their shortest round-trip form (Python
/// parses `str(value)`), booleans and everything else are `None`.
fn number(value: Option<&serde_json::Value>) -> Option<Decimal> {
    match value? {
        serde_json::Value::String(text) => text.parse::<Decimal>().ok(),
        serde_json::Value::Number(number) => number.to_string().parse::<Decimal>().ok(),
        _ => None,
    }
}

/// Parses a positive amount the way the Python `_positive` does: a
/// decimal above zero, everything else `None`.
fn positive(value: Option<Decimal>) -> Option<Decimal> {
    value.filter(|amount| *amount > Decimal::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recorded global summary the Python suite replays in
    /// `test_parse_global_reads_recorded_summary`.
    fn recorded_payload() -> serde_json::Value {
        serde_json::json!({
            "data": {
                "market_cap_percentage": {
                    "btc": 53.40446522646769,
                    "eth": 10.145457484572988
                },
                "total_market_cap": {"usd": 1693240143689.859},
                "market_cap_change_percentage_24h_usd": -2.0324658756177367,
                "total_volume": {"usd": 78730103304.81985},
                "volume_change_percentage_24h_usd": 22.568162686589847,
                "active_cryptocurrencies": 20812,
                "updated_at": 1797397946
            }
        })
    }

    #[test]
    fn parses_the_recorded_global_summary() {
        let summary = parse_global_summary(&recorded_payload()).expect("a valid summary");
        assert_eq!(
            summary.btc_dominance,
            Some("53.40446522646769".parse().unwrap())
        );
        assert_eq!(
            summary.eth_dominance,
            Some("10.145457484572988".parse().unwrap())
        );
        assert_eq!(
            summary.total_market_cap_usd,
            Some("1693240143689.859".parse().unwrap())
        );
        assert_eq!(
            summary.total_market_cap_change_24h_usd,
            Some("-2.0324658756177367".parse().unwrap())
        );
        assert_eq!(
            summary.total_volume_usd,
            Some("78730103304.81985".parse().unwrap())
        );
        assert_eq!(
            summary.volume_change_24h_usd,
            Some("22.568162686589847".parse().unwrap())
        );
        assert_eq!(summary.active_cryptocurrencies, Some(20812));
        assert_eq!(summary.updated_at_ms, Some(1797397946000));
    }

    #[test]
    fn rejects_malformed_bodies() {
        for body in [
            serde_json::json!({"status": "error"}),
            serde_json::json!([]),
            serde_json::json!("text"),
            serde_json::json!({"data": []}),
            serde_json::json!({"data": 5}),
        ] {
            assert!(parse_global_summary(&body).is_err(), "{body}");
        }
    }

    #[test]
    fn keeps_only_positive_amounts_and_numeric_strings() {
        let payload = serde_json::json!({
            "data": {
                "market_cap_percentage": {"btc": "53.4", "eth": -1.0},
                "total_market_cap": {"usd": 0},
                "updated_at": "1797397946"
            }
        });
        let summary = parse_global_summary(&payload).expect("a valid summary");
        assert_eq!(summary.btc_dominance, Some("53.4".parse().unwrap()));
        assert_eq!(summary.eth_dominance, None);
        assert_eq!(summary.total_market_cap_usd, None);
        assert_eq!(summary.updated_at_ms, Some(1797397946000));
    }
}
