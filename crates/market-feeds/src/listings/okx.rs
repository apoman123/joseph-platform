// SPDX-License-Identifier: MIT
//! OKX spot instruments from `GET /api/v5/public/instruments?instType=SPOT`,
//! as the Python adapter's `parse_instrument` lists them.

use super::{
    Body, VenueListing, canonical_coin, coin_class, decimal, get, get_json, nonzero,
    optional_decimal, required, text,
};
use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use serde_json::Value;
use std::sync::Arc;

/// Public REST origin.
pub const DEFAULT_ORIGIN: &str = "https://www.okx.com";

/// Returns the contract status of an OKX `state`.
fn status(state: &str) -> &'static str {
    match state {
        "live" => "TRADING",
        "suspend" => "HALTED",
        "preopen" | "test" => "PRE_LAUNCH",
        _ => "UNKNOWN",
    }
}

/// Converts one spot `row` fetched at `now_ms`.
pub fn parse_row(row: &Value, now_ms: u64) -> Result<Value, MarketError> {
    let inst_id = required(row, "instId")?;
    let base = canonical_coin(&required(row, "baseCcy")?);
    let quote = required(row, "quoteCcy")?.to_uppercase();
    let lot = decimal(get(row, "lotSz").unwrap_or(&Value::String("1".into())))?;
    Ok(Body {
        venue: Venue::Okx,
        market_type: MarketType::Spot,
        venue_market_id: inst_id.clone(),
        canonical_base: base.clone(),
        settlement: quote.clone(),
        quote,
        display_symbol: inst_id,
        tick_size: decimal(get(row, "tickSz").unwrap_or(&Value::String("0.01".into())))?,
        lot_size: lot,
        min_qty: nonzero(optional_decimal(row.get("minSz"))?).unwrap_or(lot),
        max_qty: None,
        min_notional: None,
        linear: true,
        status: status(&text(row.get("state"))),
        funding_interval_hours: None,
        max_leverage: None,
        asset_class: coin_class(&base),
        source: "okx.rest",
        as_of_ms: now_ms,
    }
    .into_value())
}

/// Converts the instruments `payload` fetched at `now_ms`, or returns
/// Unavailable when its `code` is not `"0"`.
pub fn parse(payload: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    if text(payload.get("code")) != "0" {
        return Err(MarketError::Unavailable);
    }
    let rows = get(payload, "data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let bodies = rows
        .iter()
        .map(|row| parse_row(row, now_ms))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(super::unique(bodies))
}

/// Lists OKX spot instruments.
pub struct OkxListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// REST origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl OkxListing {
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

impl VenueListing for OkxListing {
    /// Returns OKX.
    fn venue(&self) -> Venue {
        Venue::Okx
    }

    /// Fetches and parses the spot instruments.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = format!("{}/api/v5/public/instruments", self.origin);
            let payload = get_json(&self.client, &url, &[("instType", "SPOT".into())]).await?;
            parse(&payload, self.clock.now_ms())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};

    /// Lists the sample spot pairs like the Python adapter.
    #[test]
    fn matches_python_goldens() {
        let payload: Value =
            serde_json::from_str(include_str!("../../fixtures/okx/instruments_spot.json")).unwrap();
        let bodies = parse(&payload, NOW_MS).unwrap();
        assert_matches(&bodies, include_str!("../../fixtures/listings/okx.json"));
        assert!(parse(&serde_json::json!({"code": "50011", "data": []}), NOW_MS).is_err());
    }
}
