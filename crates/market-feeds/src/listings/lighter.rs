// SPDX-License-Identifier: MIT
//! Lighter (zkLighter mainnet) perpetuals from `GET /orderBooks`, as the
//! Python adapter's `parse_order_books` lists them: `perp` books only,
//! quoted in USD against USDC settlement, with ticks and lots from the
//! published decimals; the asset class is not published, so instruments
//! are `UNKNOWN`.

use super::{Body, VenueListing, decimal, get_json, optional_decimal, pow10, required, truthy};
use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::Arc;

/// Public REST origin.
pub const DEFAULT_ORIGIN: &str = "https://mainnet.zklighter.elliot.ai/api/v1";

/// Returns the required integer member `field` of `row`.
fn integer(row: &Value, field: &str) -> Result<i64, MarketError> {
    required(row, field)?
        .trim()
        .parse()
        .map_err(|_| MarketError::Unavailable)
}

/// Converts one `orderBooks` entry `row` fetched at `now_ms`, or returns
/// None for a book that is not a perpetual.
pub fn parse_row(row: &Value, now_ms: u64) -> Result<Option<Value>, MarketError> {
    if row.get("market_type").and_then(Value::as_str) != Some("perp") {
        return Ok(None);
    }
    let symbol = required(row, "symbol")?;
    let size_dec = integer(row, "supported_size_decimals")?;
    let price_dec = integer(row, "supported_price_decimals")?;
    let status = if row.get("status").and_then(Value::as_str) == Some("active")
        && truthy(row.get("is_frozen")).is_none()
    {
        "TRADING"
    } else {
        "HALTED"
    };
    Ok(Some(
        Body {
            venue: Venue::Lighter,
            market_type: MarketType::Perp,
            venue_market_id: symbol.clone(),
            canonical_base: symbol.clone(),
            quote: "USD".into(),
            settlement: "USDC".into(),
            display_symbol: format!("{symbol}-PERP"),
            tick_size: pow10(-price_dec)?,
            lot_size: pow10(-size_dec)?,
            min_qty: decimal(row.get("min_base_amount").ok_or(MarketError::Unavailable)?)?,
            max_qty: None,
            min_notional: optional_decimal(row.get("min_quote_amount"))?,
            // Python's `book.get("multiplier", "1")` reads the key.
            contract_multiplier: match row.get("multiplier") {
                None => Decimal::ONE,
                Some(value) => decimal(value)?,
            },
            linear: true,
            status,
            funding_interval_hours: Some(1.0),
            max_leverage: None,
            asset_class: "UNKNOWN",
            source: "lighter.rest",
            as_of_ms: now_ms,
            name: None,
            calendar: "24x7",
            listing_exchange: None,
            tick_ladder: Vec::new(),
        }
        .into_value(),
    ))
}

/// Converts the `orderBooks` `payload` fetched at `now_ms`, listing the
/// perpetual rows of its `order_books`.
pub fn parse(payload: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    let mut bodies = Vec::new();
    match payload.get("order_books") {
        // Python's `payload.get("order_books", [])` iterates nothing.
        None => {}
        Some(rows) => {
            let rows = rows.as_array().ok_or(MarketError::Unavailable)?;
            for row in rows {
                if let Some(body) = parse_row(row, now_ms)? {
                    bodies.push(body);
                }
            }
        }
    }
    Ok(super::unique(bodies))
}

/// Lists Lighter perpetuals.
pub struct LighterListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// REST origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl LighterListing {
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

impl VenueListing for LighterListing {
    /// Returns Lighter.
    fn venue(&self) -> Venue {
        Venue::Lighter
    }

    /// Fetches and parses the order books.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = format!("{}/orderBooks", self.origin);
            let payload = get_json(&self.client, &url, &[]).await?;
            parse(&payload, self.clock.now_ms())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};
    use serde_json::json;

    /// Lists the recorded order books like the Python adapter: the goldens
    /// tool's exact recording replayed through the parser, compared with
    /// the golden bodies field by field.
    #[test]
    fn matches_python_goldens() {
        let payload: Value = serde_json::from_str(include_str!(
            "../../../../joseph-market-engine/fixtures/venues/lighter/order_books.json"
        ))
        .unwrap();
        let bodies = parse(&payload, NOW_MS).unwrap();
        assert!(
            bodies
                .iter()
                .any(|body| body["instrument_id"] == "lighter:perp:BTC")
        );
        assert!(
            bodies
                .iter()
                .any(|body| body["instrument_id"] == "lighter:perp:AI16Z")
        );
        assert_matches(
            &bodies,
            include_str!("../../fixtures/listings/lighter.json"),
        );
    }

    /// Skips other books, halts frozen markets and reads the fallbacks.
    #[test]
    fn skips_other_books_and_halts_frozen() {
        let payload = json!({"order_books": [
            {"symbol": "SOL-SPOT", "market_type": "spot"},
            {"symbol": "DOGE", "market_type": "perp", "status": "active",
             "is_frozen": true, "supported_size_decimals": 1,
             "supported_price_decimals": 4, "min_base_amount": "1"},
        ]});
        let bodies = parse(&payload, 0).unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["instrument_id"], "lighter:perp:DOGE");
        assert_eq!(bodies[0]["status"], "HALTED");
        assert_eq!(bodies[0]["tick_size"], "0.0001");
        assert_eq!(bodies[0]["lot_size"], "0.1");
        assert_eq!(bodies[0]["contract_multiplier"], "1");
        // A missing order-book list lists nothing and a null one fails.
        assert!(parse(&json!({}), 0).unwrap().is_empty());
        assert!(parse(&json!({"order_books": null}), 0).is_err());
        // A book without its minimum amount is unparseable.
        let row = json!({"symbol": "X", "market_type": "perp",
                        "supported_size_decimals": 0, "supported_price_decimals": 2});
        assert!(parse_row(&row, 0).is_err());
    }
}
