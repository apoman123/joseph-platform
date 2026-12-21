// SPDX-License-Identifier: MIT
//! Bybit v5 spot, linear and inverse instruments from
//! `GET /v5/market/instruments-info`, following the page cursor, as the
//! Python adapter's `parse_instrument` lists them: spot IDs carry `S_`,
//! inverse IDs `I_`, and dated contracts are `future`.

use super::{
    Body, VenueListing, canonical_coin, coin_class, decimal, get, get_json, nonzero,
    optional_decimal, required, text,
};
use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::Arc;

/// Public REST origin.
pub const DEFAULT_ORIGIN: &str = "https://api.bybit.com";
/// Most rows one request returns.
const PAGE: u32 = 1_000;
/// Most pages read per category (Python `MAX_HISTORY_PAGES`).
const MAX_PAGES: usize = 20;
/// Categories listed, in Python's order.
const CATEGORIES: [&str; 3] = ["spot", "linear", "inverse"];

/// Returns the contract status of a Bybit `status`.
fn status(status: &str) -> &'static str {
    match status {
        "Trading" => "TRADING",
        "PreLaunch" => "PRE_LAUNCH",
        "Delivering" => "HALTED",
        "Closed" => "DELISTED",
        _ => "UNKNOWN",
    }
}

/// Converts one `instruments-info` `row` of `category` fetched at
/// `now_ms`, or returns None for an unknown contract type.
pub fn parse_row(row: &Value, category: &str, now_ms: u64) -> Result<Option<Value>, MarketError> {
    let symbol = required(row, "symbol")?;
    let contract = get(row, "contractType").map_or_else(String::new, |value| text(Some(value)));
    let (market_type, mut native) = if category == "spot" {
        (MarketType::Spot, format!("S_{symbol}"))
    } else if contract.ends_with("Perpetual") {
        (MarketType::Perp, symbol.clone())
    } else if contract.ends_with("Futures") {
        (MarketType::Future, symbol.clone())
    } else {
        return Ok(None);
    };
    if category == "inverse" {
        native = format!("I_{symbol}");
    }
    let base = canonical_coin(&required(row, "baseCoin")?);
    let quote = required(row, "quoteCoin")?.to_uppercase();
    let empty = Value::Null;
    let price = get(row, "priceFilter").unwrap_or(&empty);
    let lot = get(row, "lotSizeFilter").unwrap_or(&empty);
    let one = Value::String("1".into());
    let step = decimal(
        get(lot, "qtyStep")
            .or_else(|| get(lot, "basePrecision"))
            .unwrap_or(&one),
    )?;
    let funding = match get(row, "fundingInterval") {
        Some(minutes) => Some(
            text(Some(minutes))
                .parse::<f64>()
                .map_err(|_| MarketError::Unavailable)?
                / 60.0,
        ),
        None => None,
    };
    let leverage = get(row, "leverageFilter").unwrap_or(&empty);
    Ok(Some(
        Body {
            venue: Venue::Bybit,
            market_type,
            venue_market_id: native,
            canonical_base: base.clone(),
            settlement: get(row, "settleCoin")
                .map_or_else(|| quote.clone(), |value| text(Some(value)))
                .to_uppercase(),
            quote,
            display_symbol: symbol,
            tick_size: decimal(get(price, "tickSize").unwrap_or(&Value::String("0.01".into())))?,
            lot_size: step,
            min_qty: nonzero(optional_decimal(lot.get("minOrderQty"))?).unwrap_or(step),
            max_qty: optional_decimal(lot.get("maxOrderQty"))?,
            min_notional: optional_decimal(
                get(lot, "minNotionalValue").or_else(|| lot.get("minOrderAmt")),
            )?,
            contract_multiplier: Decimal::ONE,
            linear: category != "inverse",
            status: status(&text(row.get("status"))),
            funding_interval_hours: funding,
            max_leverage: optional_decimal(leverage.get("maxLeverage"))?,
            asset_class: coin_class(&base),
            source: "bybit.rest",
            as_of_ms: now_ms,
            name: None,
            calendar: "24x7",
            listing_exchange: None,
            tick_ladder: Vec::new(),
        }
        .into_value(),
    ))
}

/// Returns the `result` of a v5 envelope `payload`, or Unavailable when
/// its `retCode` is not zero.
fn result(payload: &Value) -> Result<&Value, MarketError> {
    if payload.get("retCode").and_then(Value::as_i64) != Some(0) {
        return Err(MarketError::Unavailable);
    }
    Ok(payload.get("result").unwrap_or(&Value::Null))
}

/// Converts one page `payload` of `category` fetched at `now_ms`,
/// appending its bodies to `bodies`; returns the next page cursor, empty
/// after the last page.
pub fn parse_page(
    payload: &Value,
    category: &str,
    now_ms: u64,
    bodies: &mut Vec<Value>,
) -> Result<String, MarketError> {
    let result = result(payload)?;
    if let Some(rows) = get(result, "list").and_then(Value::as_array) {
        for row in rows {
            if let Some(body) = parse_row(row, category, now_ms)? {
                bodies.push(body);
            }
        }
    }
    Ok(get(result, "nextPageCursor").map_or_else(String::new, |cursor| text(Some(cursor))))
}

/// Lists Bybit spot, linear and inverse instruments.
pub struct BybitListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// REST origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl BybitListing {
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

impl VenueListing for BybitListing {
    /// Returns Bybit.
    fn venue(&self) -> Venue {
        Venue::Bybit
    }

    /// Reads every category, following each page cursor.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = format!("{}/v5/market/instruments-info", self.origin);
            let mut bodies = Vec::new();
            for category in CATEGORIES {
                let mut cursor = String::new();
                for _ in 0..MAX_PAGES {
                    let mut query = vec![
                        ("category", category.to_owned()),
                        ("limit", PAGE.to_string()),
                    ];
                    if !cursor.is_empty() {
                        query.push(("cursor", cursor.clone()));
                    }
                    let payload = get_json(&self.client, &url, &query).await?;
                    cursor = parse_page(&payload, category, self.clock.now_ms(), &mut bodies)?;
                    if cursor.is_empty() {
                        break;
                    }
                }
            }
            Ok(super::unique(bodies))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};

    /// Lists the sample categories and pages like the Python adapter.
    #[test]
    fn matches_python_goldens() {
        let mut bodies = Vec::new();
        for (category, text) in [
            (
                "spot",
                include_str!("../../fixtures/bybit/instruments_spot.json"),
            ),
            (
                "linear",
                include_str!("../../fixtures/bybit/instruments_linear.json"),
            ),
            (
                "linear",
                include_str!("../../fixtures/bybit/instruments_linear_page2.json"),
            ),
            (
                "inverse",
                include_str!("../../fixtures/bybit/instruments_inverse.json"),
            ),
        ] {
            let payload: Value = serde_json::from_str(text).unwrap();
            parse_page(&payload, category, NOW_MS, &mut bodies).unwrap();
        }
        assert_matches(
            &super::super::unique(bodies),
            include_str!("../../fixtures/listings/bybit.json"),
        );
    }

    /// Rejects an error envelope.
    #[test]
    fn rejects_error_envelopes() {
        let payload = serde_json::json!({"retCode": 10001, "retMsg": "bad", "result": {}});
        assert!(parse_page(&payload, "spot", 0, &mut Vec::new()).is_err());
    }
}
