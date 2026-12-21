// SPDX-License-Identifier: MIT
//! Coinbase Exchange spot products from `GET /products`, as the Python
//! adapter's `parse_product` lists them; delisted products are left out.

use super::{
    Body, VenueListing, canonical_coin, coin_class, decimal, get, get_json, optional_decimal,
    required, text, truthy,
};
use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::Arc;

/// Public Exchange REST origin.
pub const DEFAULT_ORIGIN: &str = "https://api.exchange.coinbase.com";

/// Converts one product `row` fetched at `now_ms`, or returns None for a
/// delisted product.
pub fn parse_row(row: &Value, now_ms: u64) -> Result<Option<Value>, MarketError> {
    let state = text(row.get("status"));
    if state == "delisted" {
        return Ok(None);
    }
    let product = required(row, "id")?;
    let base = canonical_coin(&required(row, "base_currency")?);
    let quote = required(row, "quote_currency")?.to_uppercase();
    let lot = decimal(get(row, "base_increment").unwrap_or(&Value::String("1".into())))?;
    let status = match (
        state.as_str(),
        truthy(row.get("trading_disabled")).is_some(),
    ) {
        ("online", true) => "HALTED",
        ("online", false) => "TRADING",
        _ => "UNKNOWN",
    };
    Ok(Some(
        Body {
            venue: Venue::Coinbase,
            market_type: MarketType::Spot,
            venue_market_id: product.clone(),
            canonical_base: base.clone(),
            settlement: quote.clone(),
            quote,
            display_symbol: product,
            tick_size: decimal(
                get(row, "quote_increment").unwrap_or(&Value::String("0.01".into())),
            )?,
            lot_size: lot,
            min_qty: lot,
            max_qty: None,
            min_notional: optional_decimal(row.get("min_market_funds"))?,
            contract_multiplier: Decimal::ONE,
            linear: true,
            status,
            funding_interval_hours: None,
            max_leverage: None,
            asset_class: coin_class(&base),
            source: "coinbase.rest",
            as_of_ms: now_ms,
            name: None,
            calendar: "24x7",
            listing_exchange: None,
            tick_ladder: Vec::new(),
        }
        .into_value(),
    ))
}

/// Converts the `/products` `payload` fetched at `now_ms`.
pub fn parse(payload: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    let rows = match payload {
        Value::Array(rows) => rows.as_slice(),
        Value::Null => &[],
        _ => return Err(MarketError::Unavailable),
    };
    let mut bodies = Vec::new();
    for row in rows {
        if let Some(body) = parse_row(row, now_ms)? {
            bodies.push(body);
        }
    }
    Ok(super::unique(bodies))
}

/// Lists Coinbase Exchange spot products.
pub struct CoinbaseListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// REST origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl CoinbaseListing {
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

impl VenueListing for CoinbaseListing {
    /// Returns Coinbase.
    fn venue(&self) -> Venue {
        Venue::Coinbase
    }

    /// Fetches and parses the products.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = format!("{}/products", self.origin);
            let payload = get_json(&self.client, &url, &[]).await?;
            parse(&payload, self.clock.now_ms())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};

    /// Lists the sample products like the Python adapter.
    #[test]
    fn matches_python_goldens() {
        let payload: Value =
            serde_json::from_str(include_str!("../../fixtures/coinbase/products.json")).unwrap();
        let bodies = parse(&payload, NOW_MS).unwrap();
        assert_matches(
            &bodies,
            include_str!("../../fixtures/listings/coinbase.json"),
        );
    }
}
