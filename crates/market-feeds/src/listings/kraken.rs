// SPDX-License-Identifier: MIT
//! Kraken spot pairs from `GET /0/public/AssetPairs`, as the Python
//! adapter's `parse_pair` lists them: IDs are the pairs' alternate names,
//! symbols their `BASE/QUOTE` WebSocket names, and Kraken's `XBT` and
//! `XDG` codes map to `BTC` and `DOGE`.

use super::{
    Body, VenueListing, canonical_coin, coin_class, get, get_json, nonzero, optional_decimal,
    pow10, required, text,
};
use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::Arc;

/// Public REST origin.
pub const DEFAULT_ORIGIN: &str = "https://api.kraken.com";

/// Returns the contract status of a Kraken pair `status`.
fn status(status: &str) -> &'static str {
    match status {
        "online" => "TRADING",
        "cancel_only" | "post_only" | "limit_only" | "reduce_only" => "HALTED",
        "delisted" => "DELISTED",
        _ => "UNKNOWN",
    }
}

/// Returns the integer member `field` of `row`, or `default` when absent,
/// as Python's `int(row.get(field, default))`.
fn integer(row: &Value, field: &str, default: i64) -> Result<i64, MarketError> {
    match row.get(field) {
        None => Ok(default),
        value => text(value)
            .trim()
            .parse()
            .map_err(|_| MarketError::Unavailable),
    }
}

/// Converts one `AssetPairs` entry `row` fetched at `now_ms`, or returns
/// None for a pair without a `BASE/QUOTE` WebSocket name.
pub fn parse_row(row: &Value, now_ms: u64) -> Result<Option<Value>, MarketError> {
    let wsname = get(row, "wsname").map_or_else(String::new, |value| text(Some(value)));
    let Some((base_code, quote_code)) = wsname.split_once('/') else {
        return Ok(None);
    };
    if quote_code.contains('/') {
        return Ok(None);
    }
    let base = canonical_coin(base_code);
    let quote = canonical_coin(quote_code);
    let tick = match nonzero(optional_decimal(row.get("tick_size"))?) {
        Some(tick) => tick,
        None => pow10(-integer(row, "pair_decimals", 2)?)?,
    };
    let lot = pow10(-integer(row, "lot_decimals", 8)?)?;
    let altname = required(row, "altname")?;
    let state = row
        .get("status")
        .map_or_else(|| "online".to_owned(), |value| text(Some(value)));
    Ok(Some(
        Body {
            venue: Venue::Kraken,
            market_type: MarketType::Spot,
            venue_market_id: altname,
            canonical_base: base.clone(),
            settlement: quote.clone(),
            quote,
            display_symbol: wsname.clone(),
            tick_size: tick,
            lot_size: lot,
            min_qty: nonzero(optional_decimal(row.get("ordermin"))?).unwrap_or(lot),
            max_qty: None,
            min_notional: optional_decimal(row.get("costmin"))?,
            contract_multiplier: Decimal::ONE,
            linear: true,
            status: status(&state),
            funding_interval_hours: None,
            max_leverage: None,
            asset_class: coin_class(&base),
            source: "kraken.rest",
            as_of_ms: now_ms,
            name: None,
            calendar: "24x7",
            listing_exchange: None,
            tick_ladder: Vec::new(),
        }
        .into_value(),
    ))
}

/// Converts the `AssetPairs` `payload` fetched at `now_ms`, or returns
/// Unavailable for an envelope reporting errors.
pub fn parse(payload: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    if get(payload, "error").is_some() {
        return Err(MarketError::Unavailable);
    }
    let mut bodies = Vec::new();
    if let Some(pairs) = get(payload, "result").and_then(Value::as_object) {
        for row in pairs.values() {
            if let Some(body) = parse_row(row, now_ms)? {
                bodies.push(body);
            }
        }
    }
    Ok(super::unique(bodies))
}

/// Lists Kraken spot pairs.
pub struct KrakenListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// REST origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl KrakenListing {
    /// Lists from `origin`, stamping fetch times with `clock`. Returns
    /// Unavailable when the HTTP client cannot initialize.
    pub fn new(origin: impl Into<String>, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            client: http::client()?,
            origin: origin.into(),
            clock,
        })
    }
}

impl VenueListing for KrakenListing {
    /// Returns Kraken.
    fn venue(&self) -> Venue {
        Venue::Kraken
    }

    /// Fetches and parses the asset pairs.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = format!("{}/0/public/AssetPairs", self.origin);
            let payload = get_json(&self.client, &url, &[]).await?;
            parse(&payload, self.clock.now_ms())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};

    /// Lists the sample pairs like the Python adapter.
    #[test]
    fn matches_python_goldens() {
        let payload: Value =
            serde_json::from_str(include_str!("../../fixtures/kraken/asset_pairs_all.json"))
                .unwrap();
        let bodies = parse(&payload, NOW_MS).unwrap();
        assert_matches(&bodies, include_str!("../../fixtures/listings/kraken.json"));
        let failed = serde_json::json!({"error": ["EGeneral:Unavailable"], "result": {}});
        assert!(parse(&failed, NOW_MS).is_err());
    }
}
