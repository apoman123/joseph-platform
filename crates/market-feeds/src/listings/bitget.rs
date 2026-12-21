// SPDX-License-Identifier: MIT
//! Bitget USDT-FUTURES perpetuals from `GET /api/v2/mix/market/contracts`,
//! as the Python adapter's `parse_contract` lists them: only
//! `symbolType` `perpetual` rows, the tick from `priceEndStep` times
//! `10^-pricePlace`, the settlement from the first `supportMarginCoins`
//! entry, and the funding interval from `fundInterval`, 8 hours when the
//! contract publishes none.

use super::{Body, VenueListing, decimal, get, get_json, optional_decimal, pow10, required, text};
use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::Arc;

/// Public REST origin.
pub const DEFAULT_ORIGIN: &str = "https://api.bitget.com";
/// Contract product listed, as Python's `PRODUCT`.
const PRODUCT: &str = "USDT-FUTURES";
/// Funding interval of contracts that publish no `fundInterval`.
const DEFAULT_FUNDING_HOURS: f64 = 8.0;

/// Returns the contract status of a Bitget `symbolStatus`.
fn status(status: &str) -> &'static str {
    match status {
        "normal" => "TRADING",
        "listed" => "PRE_LAUNCH",
        "maintain" | "limit_open" | "restrictedAPI" => "HALTED",
        "off" => "DELISTED",
        _ => "UNKNOWN",
    }
}

/// Converts one `contracts` row fetched at `now_ms`, or returns None for a
/// contract that is not perpetual.
pub fn parse_row(row: &Value, now_ms: u64) -> Result<Option<Value>, MarketError> {
    if row.get("symbolType").and_then(Value::as_str) != Some("perpetual") {
        return Ok(None);
    }
    let native = required(row, "symbol")?;
    // Bitget gives the price precision in decimal places and the tick in
    // units of the last place: step 5 with 2 places is a 0.05 tick.
    let step = row.get("priceEndStep").ok_or(MarketError::Unavailable)?;
    let place: i64 = required(row, "pricePlace")?
        .trim()
        .parse()
        .map_err(|_| MarketError::Unavailable)?;
    // The first supported margin coin settles the contract; Bitget
    // publishes an empty list for coins that support no margin trading,
    // which Python settles in USDT.
    let settlement = get(row, "supportMarginCoins")
        .and_then(Value::as_array)
        .and_then(|coins| coins.first())
        .map_or_else(|| "USDT".to_owned(), |coin| text(Some(coin)));
    let funding = match get(row, "fundInterval") {
        Some(interval) => Some(
            text(Some(interval))
                .parse::<f64>()
                .map_err(|_| MarketError::Unavailable)?,
        ),
        None => None,
    };
    Ok(Some(
        Body {
            venue: Venue::Bitget,
            market_type: MarketType::Perp,
            venue_market_id: native.clone(),
            canonical_base: required(row, "baseCoin")?,
            quote: required(row, "quoteCoin")?,
            settlement,
            display_symbol: native,
            tick_size: decimal(step)? * pow10(-place)?,
            lot_size: decimal(row.get("sizeMultiplier").ok_or(MarketError::Unavailable)?)?,
            min_qty: decimal(row.get("minTradeNum").ok_or(MarketError::Unavailable)?)?,
            max_qty: optional_decimal(row.get("maxOrderQty"))?,
            min_notional: optional_decimal(row.get("minTradeUSDT"))?,
            contract_multiplier: Decimal::ONE,
            linear: true,
            status: status(&text(row.get("symbolStatus"))),
            funding_interval_hours: Some(funding.unwrap_or(DEFAULT_FUNDING_HOURS)),
            max_leverage: optional_decimal(row.get("maxLever"))?,
            asset_class: if row.get("isRwa").and_then(Value::as_str) == Some("YES") {
                "RWA"
            } else {
                "CRYPTO"
            },
            source: "bitget.rest",
            as_of_ms: now_ms,
            name: None,
        }
        .into_value(),
    ))
}

/// Converts the `contracts` `payload` fetched at `now_ms`, listing the
/// perpetual rows of its `data`.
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

/// Lists Bitget USDT-FUTURES perpetuals.
pub struct BitgetListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// REST origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl BitgetListing {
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

impl VenueListing for BitgetListing {
    /// Returns Bitget.
    fn venue(&self) -> Venue {
        Venue::Bitget
    }

    /// Fetches and parses the `USDT-FUTURES` contracts.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = format!("{}/api/v2/mix/market/contracts", self.origin);
            let payload = get_json(&self.client, &url, &[(PRODUCT, PRODUCT.to_owned())]).await?;
            parse(&payload, self.clock.now_ms())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};
    use serde_json::json;

    /// Synthetic `contracts` rows following the documented v2 format,
    /// covering the parser's branches.
    const PAYLOAD: &str = r#"{"data": [
      {"symbol": "BTCUSDT", "symbolType": "perpetual", "baseCoin": "BTC", "quoteCoin": "USDT",
       "supportMarginCoins": ["USDT"], "priceEndStep": "5", "pricePlace": "2",
       "sizeMultiplier": "0.001", "minTradeNum": "0.001", "maxOrderQty": "100000",
       "minTradeUSDT": "1", "symbolStatus": "normal", "isRwa": "NO", "fundInterval": "8",
       "maxLever": "125"},
      {"symbol": "ETHUSDT", "symbolType": "perpetual", "baseCoin": "ETH", "quoteCoin": "USDT",
       "priceEndStep": "10", "pricePlace": "3", "sizeMultiplier": "0.01",
       "minTradeNum": "0.01", "symbolStatus": "listed", "fundInterval": "4"},
      {"symbol": "PAXGUSDT", "symbolType": "perpetual", "baseCoin": "PAXG", "quoteCoin": "USDT",
       "supportMarginCoins": ["USDC", "USDT"], "priceEndStep": "1", "pricePlace": "2",
       "sizeMultiplier": "0.01", "minTradeNum": "0.01", "maxOrderQty": "0",
       "symbolStatus": "off", "isRwa": "YES", "maxLever": "0"},
      {"symbol": "XRPUSDT_261225", "symbolType": "delivery", "baseCoin": "XRP",
       "quoteCoin": "USDT"},
      {"symbol": "SOLUSDT", "symbolType": "perpetual", "baseCoin": "SOL", "quoteCoin": "USDT",
       "supportMarginCoins": [], "priceEndStep": "3", "pricePlace": "1",
       "sizeMultiplier": "0.1", "minTradeNum": "0.1", "symbolStatus": "maintain"}
    ]}"#;

    /// Golden bodies of the Python adapters for the sample above.
    const GOLDEN: &str = r#"{
  "as_of_ms": 1795277530000,
  "instruments": [
    {
      "instrument_id": "bitget:perp:BTCUSDT",
      "key": {
        "venue": "bitget",
        "market_type": "perp",
        "venue_market_id": "BTCUSDT",
        "canonical_base": "BTC",
        "quote": "USDT",
        "settlement": "USDT",
        "instrument_version": 1
      },
      "display_symbol": "BTCUSDT",
      "tick_size": "0.05",
      "lot_size": "0.001",
      "min_qty": "0.001",
      "max_qty": "100000",
      "min_notional": "1",
      "contract_multiplier": "1",
      "linear": true,
      "status": "TRADING",
      "funding_interval_hours": 8.0,
      "max_leverage": "125",
      "asset_class": "CRYPTO",
      "source": "bitget.rest",
      "as_of_ms": 1795277530000,
      "calendar": "24x7",
      "listing_exchange": null,
      "tick_ladder": [],
      "price_limit_pct": null,
      "board_lot": null,
      "name": null,
      "local_name": null
    },
    {
      "instrument_id": "bitget:perp:ETHUSDT",
      "key": {
        "venue": "bitget",
        "market_type": "perp",
        "venue_market_id": "ETHUSDT",
        "canonical_base": "ETH",
        "quote": "USDT",
        "settlement": "USDT",
        "instrument_version": 1
      },
      "display_symbol": "ETHUSDT",
      "tick_size": "0.01",
      "lot_size": "0.01",
      "min_qty": "0.01",
      "max_qty": null,
      "min_notional": null,
      "contract_multiplier": "1",
      "linear": true,
      "status": "PRE_LAUNCH",
      "funding_interval_hours": 4.0,
      "max_leverage": null,
      "asset_class": "CRYPTO",
      "source": "bitget.rest",
      "as_of_ms": 1795277530000,
      "calendar": "24x7",
      "listing_exchange": null,
      "tick_ladder": [],
      "price_limit_pct": null,
      "board_lot": null,
      "name": null,
      "local_name": null
    },
    {
      "instrument_id": "bitget:perp:PAXGUSDT",
      "key": {
        "venue": "bitget",
        "market_type": "perp",
        "venue_market_id": "PAXGUSDT",
        "canonical_base": "PAXG",
        "quote": "USDT",
        "settlement": "USDC",
        "instrument_version": 1
      },
      "display_symbol": "PAXGUSDT",
      "tick_size": "0.01",
      "lot_size": "0.01",
      "min_qty": "0.01",
      "max_qty": "0",
      "min_notional": null,
      "contract_multiplier": "1",
      "linear": true,
      "status": "DELISTED",
      "funding_interval_hours": 8.0,
      "max_leverage": "0",
      "asset_class": "RWA",
      "source": "bitget.rest",
      "as_of_ms": 1795277530000,
      "calendar": "24x7",
      "listing_exchange": null,
      "tick_ladder": [],
      "price_limit_pct": null,
      "board_lot": null,
      "name": null,
      "local_name": null
    },
    {
      "instrument_id": "bitget:perp:SOLUSDT",
      "key": {
        "venue": "bitget",
        "market_type": "perp",
        "venue_market_id": "SOLUSDT",
        "canonical_base": "SOL",
        "quote": "USDT",
        "settlement": "USDT",
        "instrument_version": 1
      },
      "display_symbol": "SOLUSDT",
      "tick_size": "0.3",
      "lot_size": "0.1",
      "min_qty": "0.1",
      "max_qty": null,
      "min_notional": null,
      "contract_multiplier": "1",
      "linear": true,
      "status": "HALTED",
      "funding_interval_hours": 8.0,
      "max_leverage": null,
      "asset_class": "CRYPTO",
      "source": "bitget.rest",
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

    /// Lists the sample contracts like the Python adapter.
    #[test]
    fn matches_python_goldens() {
        let payload: Value = serde_json::from_str(PAYLOAD).unwrap();
        let bodies = parse(&payload, NOW_MS).unwrap();
        assert!(
            bodies
                .iter()
                .any(|body| body["instrument_id"] == "bitget:perp:BTCUSDT")
        );
        assert!(
            !bodies
                .iter()
                .any(|body| body["instrument_id"] == "bitget:perp:XRPUSDT_261225")
        );
        assert_matches(&bodies, GOLDEN);
    }

    /// Skips non-perpetuals and rejects malformed rows and envelopes.
    #[test]
    fn skips_dated_contracts_and_rejects_malformed() {
        let payload = json!({"data": [
            {"symbol": "BTCUSDT_261225", "symbolType": "delivery", "baseCoin": "BTC"},
        ]});
        assert!(parse(&payload, 0).unwrap().is_empty());
        assert!(parse(&json!({}), 0).unwrap().is_empty());
        assert!(parse(&json!({"data": null}), 0).is_err());
        // A perpetual without its required fields is unparseable.
        assert!(parse(&json!({"data": [{"symbolType": "perpetual"}]}), 0).is_err());
        // An empty margin-coin list settles in USDT and a zero fund
        // interval falls back to the default.
        let row = json!({"symbol": "XUSDT", "symbolType": "perpetual", "baseCoin": "X",
                        "quoteCoin": "USDT", "supportMarginCoins": [], "priceEndStep": "1",
                        "pricePlace": "0", "sizeMultiplier": "1", "minTradeNum": "1",
                        "fundInterval": 0});
        let bodies = parse(&json!({"data": [row]}), 0).unwrap();
        assert_eq!(bodies[0]["key"]["settlement"], "USDT");
        assert_eq!(bodies[0]["funding_interval_hours"], json!(8.0));
    }
}
