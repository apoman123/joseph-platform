// SPDX-License-Identifier: MIT
//! MEXC Futures perpetuals from `GET /api/v1/contract/detail`, as the
//! Python adapter's `parse_detail` lists them: `futureType` 1 rows only,
//! quantities converted from contracts to base units with `contractSize`,
//! and the asset class from the `conceptPlate` tags.

use super::{Body, VenueListing, decimal, get, get_json, optional_decimal, required, text};
use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::Arc;

/// Public REST origin.
pub const DEFAULT_ORIGIN: &str = "https://contract.mexc.com";

/// `conceptPlate` tags of stock, stock-index and ETF contracts.
const EQUITY_TAGS: [&str; 8] = [
    "mc-trade-zone-Stock",
    "mc-trade-zone-usstocks",
    "mc-trade-zone-stockindex",
    "mc-trade-zone-ETF",
    "mc-trade-zone-hkstocks",
    "mc-trade-zone-jpstocks",
    "mc-trade-zone-twstocks",
    "mc-trade-zone-stockmeme",
];
/// `conceptPlate` tags of commodity, metal, forex and RWA contracts.
const RWA_TAGS: [&str; 6] = [
    "mc-trade-zone-Commodities",
    "mc-trade-zone-metals",
    "mc-trade-zone-metalsfutures",
    "mc-trade-zone-Forex",
    "mc-trade-zone-RWA",
    "mc-trade-zone-OIL",
];

/// Returns the contract status of a MEXC `state`: 0 enabled, 1 delivering,
/// 2 delivered, 3 offline, 4 paused.
fn status(state: i64) -> &'static str {
    match state {
        0 => "TRADING",
        1 | 4 => "HALTED",
        2 | 3 => "DELISTED",
        _ => "UNKNOWN",
    }
}

/// Returns the asset class of a `conceptPlate` `tags` member.
fn asset_class(tags: Option<&Value>) -> &'static str {
    let listed = tags
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let tagged = |name: &str| listed.iter().any(|tag| tag.as_str() == Some(name));
    if EQUITY_TAGS.iter().any(|&name| tagged(name)) {
        "EQUITY"
    } else if RWA_TAGS.iter().any(|&name| tagged(name)) {
        "RWA"
    } else {
        "CRYPTO"
    }
}

/// Converts one `detail` row fetched at `now_ms`, or returns None for a
/// contract that is not a perpetual. Quantities are converted from
/// contracts to base units with `contractSize`.
pub fn parse_row(row: &Value, now_ms: u64) -> Result<Option<Value>, MarketError> {
    // ``futureType`` 1 is a perpetual; other types are delivery contracts.
    let kind = match row.get("futureType") {
        None => 1,
        Some(value) => text(Some(value))
            .trim()
            .parse()
            .map_err(|_| MarketError::Unavailable)?,
    };
    if kind != 1 {
        return Ok(None);
    }
    let native = required(row, "symbol")?;
    let size = decimal(row.get("contractSize").ok_or(MarketError::Unavailable)?)?;
    let base = required(row, "baseCoin")?;
    let quote = required(row, "quoteCoin")?;
    // Python's `row.get(field, 1)` reads the key, not its truthiness.
    let unit = |field: &str| -> Result<Decimal, MarketError> {
        match row.get(field) {
            None => Ok(Decimal::ONE),
            Some(value) => decimal(value),
        }
    };
    let state = match row.get("state") {
        None => -1,
        Some(value) => text(Some(value))
            .trim()
            .parse()
            .map_err(|_| MarketError::Unavailable)?,
    };
    Ok(Some(
        Body {
            venue: Venue::Mexc,
            market_type: MarketType::Perp,
            venue_market_id: native.clone(),
            canonical_base: base,
            quote: quote.clone(),
            // Python's `row.get("settleCoin", row["quoteCoin"])`.
            settlement: match row.get("settleCoin") {
                None => quote,
                Some(value) => text(Some(value)),
            },
            display_symbol: native,
            tick_size: decimal(row.get("priceUnit").ok_or(MarketError::Unavailable)?)?,
            lot_size: size * unit("volUnit")?,
            min_qty: size * unit("minVol")?,
            max_qty: match get(row, "maxVol") {
                Some(value) => Some(size * decimal(value)?),
                None => None,
            },
            min_notional: None,
            contract_multiplier: size,
            linear: true,
            status: status(state),
            funding_interval_hours: None,
            max_leverage: optional_decimal(row.get("maxLeverage"))?,
            asset_class: asset_class(get(row, "conceptPlate")),
            source: "mexc.rest",
            as_of_ms: now_ms,
            name: None,
        }
        .into_value(),
    ))
}

/// Converts the `detail` `payload` fetched at `now_ms`, listing the rows
/// of its `data`.
pub fn parse(payload: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    let mut bodies = Vec::new();
    match payload.get("data") {
        // Python's `payload.get("data", [])` iterates nothing.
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

/// Lists MEXC Futures perpetuals.
pub struct MexcListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// REST origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl MexcListing {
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

impl VenueListing for MexcListing {
    /// Returns MEXC.
    fn venue(&self) -> Venue {
        Venue::Mexc
    }

    /// Fetches and parses the contract details.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = format!("{}/api/v1/contract/detail", self.origin);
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

    /// Golden bodies of the Python adapters for the recorded row below.
    const GOLDEN: &str = r#"{
  "as_of_ms": 1795277530000,
  "instruments": [
    {
      "instrument_id": "mexc:perp:BTC_USDT",
      "key": {
        "venue": "mexc",
        "market_type": "perp",
        "venue_market_id": "BTC_USDT",
        "canonical_base": "BTC",
        "quote": "USDT",
        "settlement": "USDT",
        "instrument_version": 1
      },
      "display_symbol": "BTC_USDT",
      "tick_size": "0.1",
      "lot_size": "0.0001",
      "min_qty": "0.0001",
      "max_qty": "40",
      "min_notional": null,
      "contract_multiplier": "0.0001",
      "linear": true,
      "status": "TRADING",
      "funding_interval_hours": null,
      "max_leverage": "500",
      "asset_class": "CRYPTO",
      "source": "mexc.rest",
      "as_of_ms": 1795277530000,
      "calendar": "24x7",
      "listing_exchange": null,
      "tick_ladder": [],
      "price_limit_pct": null,
      "board_lot": null,
      "name": null,
      "local_name": null
    }
  ]
}"#;

    /// Lists the recorded BTC_USDT contract like the Python adapter. The
    /// capture holds the single-symbol envelope; the full detail endpoint
    /// answers its row in a list.
    #[test]
    fn matches_python_goldens() {
        let capture: Value =
            serde_json::from_str(include_str!("../../fixtures/mexc/detail_btc_usdt.json")).unwrap();
        let payload = json!({"code": 0, "data": [capture["data"].clone()]});
        let bodies = parse(&payload, NOW_MS).unwrap();
        assert!(
            bodies
                .iter()
                .any(|body| body["instrument_id"] == "mexc:perp:BTC_USDT")
        );
        assert_matches(&bodies, GOLDEN);
    }

    /// Skips delivery contracts and reads the field fallbacks.
    #[test]
    fn reads_fallbacks_and_skips_delivery() {
        let delivery = json!({"symbol": "BTC_USDT", "futureType": 2});
        assert!(parse_row(&delivery, 0).unwrap().is_none());
        // A row without `futureType` is a perpetual; `settleCoin` falls
        // back to the quote coin, a zero `maxVol` publishes no maximum,
        // a missing `state` is unknown and an equity tag makes it EQUITY.
        let row = json!({"symbol": "TSLA_USDT", "baseCoin": "TSLA", "quoteCoin": "USDT",
                        "contractSize": "1", "priceUnit": "0.01", "maxVol": 0,
                        "conceptPlate": ["mc-trade-zone-usstocks"]});
        let body = parse_row(&row, 0).unwrap().unwrap();
        assert_eq!(body["key"]["settlement"], "USDT");
        assert_eq!(body["max_qty"], json!(null));
        assert_eq!(body["status"], "UNKNOWN");
        assert_eq!(body["asset_class"], "EQUITY");
        assert_eq!(body["lot_size"], "1");
        assert_eq!(body["min_qty"], "1");
        // A commodity tag makes it RWA before the crypto default.
        let row = json!({"symbol": "X", "baseCoin": "X", "quoteCoin": "USDT",
                        "contractSize": "1", "priceUnit": "0.01",
                        "conceptPlate": ["mc-trade-zone-metals"]});
        let body = parse_row(&row, 0).unwrap().unwrap();
        assert_eq!(body["asset_class"], "RWA");
        // A contract without its size or tick is unparseable.
        assert!(parse_row(&json!({"symbol": "X"}), 0).is_err());
    }
}
