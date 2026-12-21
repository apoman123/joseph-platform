// SPDX-License-Identifier: MIT
//! Binance USDⓈ-M perpetuals from `GET /fapi/v1/exchangeInfo` with funding
//! intervals from `GET /fapi/v1/fundingInfo`, and spot pairs from the spot
//! `GET /api/v3/exchangeInfo`, as the Python adapter's `parse_instrument`
//! and `parse_spot_instrument` list them: the perpetuals first, then the
//! spot pairs. Both share native symbols (`BTCUSDT`), so each list keeps
//! its own rows. A failed spot listing keeps the previous spot pairs and
//! never fails the perpetuals, as in Python.

use super::{
    Body, VenueListing, canonical_coin, coin_class, decimal, get, get_json, optional_decimal,
    required, text,
};
use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

/// Public USDⓈ-M REST origin.
pub const DEFAULT_ORIGIN: &str = "https://fapi.binance.com";
/// Public spot market-data origin serving `/api/v3/exchangeInfo`.
pub const SPOT_ORIGIN: &str = "https://data-api.binance.vision";
/// Funding interval of symbols `fundingInfo` does not list.
const DEFAULT_FUNDING_HOURS: f64 = 8.0;

/// Returns the contract status of a Binance symbol `status`.
fn status(status: &str) -> &'static str {
    match status {
        "TRADING" => "TRADING",
        "PENDING_TRADING" => "PRE_LAUNCH",
        "SETTLING" | "CLOSE" => "DELISTED",
        "DELIVERING" => "HALTED",
        _ => "UNKNOWN",
    }
}

/// Returns the asset class of an `exchangeInfo` `symbol` from its
/// `underlyingType` and `underlyingSubType`.
fn asset_class(symbol: &Value) -> &'static str {
    let underlying = symbol
        .get("underlyingType")
        .map_or_else(String::new, |value| text(Some(value)));
    let rwa_subtype = match symbol.get("underlyingSubType") {
        Some(Value::Array(items)) => items.iter().any(|item| item.as_str() == Some("RWA")),
        Some(Value::String(subtype)) => subtype.contains("RWA"),
        _ => false,
    };
    match underlying.as_str() {
        "EQUITY" | "HK_EQUITY" | "KR_EQUITY" | "CN_EQUITY" => "EQUITY",
        "COMMODITY" | "FX" | "INDEX" => "RWA",
        _ if rwa_subtype => "RWA",
        "COIN" => "CRYPTO",
        _ => "UNKNOWN",
    }
}

/// Returns the funding interval in hours of each symbol `fundingInfo`
/// lists with one.
fn funding_hours(funding: &Value) -> Result<HashMap<String, f64>, MarketError> {
    let rows = funding.as_array().ok_or(MarketError::Unavailable)?;
    let mut hours = HashMap::new();
    for row in rows {
        if let Some(interval) = get(row, "fundingIntervalHours") {
            let interval: f64 = text(Some(interval))
                .parse()
                .map_err(|_| MarketError::Unavailable)?;
            hours.insert(required(row, "symbol")?, interval);
        }
    }
    Ok(hours)
}

/// Converts one `exchangeInfo` `symbol` fetched at `now_ms`, or returns
/// None for a contract that is not perpetual.
fn parse_symbol(
    symbol: &Value,
    hours: &HashMap<String, f64>,
    now_ms: u64,
) -> Result<Option<Value>, MarketError> {
    let contract = symbol.get("contractType").and_then(Value::as_str);
    if !matches!(contract, Some("PERPETUAL" | "TRADIFI_PERPETUAL")) {
        return Ok(None);
    }
    let filters: HashMap<String, &Value> = symbol
        .get("filters")
        .and_then(Value::as_array)
        .map(|filters| {
            filters
                .iter()
                .map(|filter| (text(filter.get("filterType")), filter))
                .collect()
        })
        .unwrap_or_default();
    let field = |filter: &str, name: &str| filters.get(filter).and_then(|f| f.get(name));
    let zero = Value::String("0".into());
    let native = required(symbol, "symbol")?;
    let quote = required(symbol, "quoteAsset")?;
    Ok(Some(
        Body {
            venue: Venue::Binance,
            market_type: MarketType::Perp,
            venue_market_id: native.clone(),
            canonical_base: required(symbol, "baseAsset")?,
            settlement: symbol
                .get("marginAsset")
                .map_or_else(|| quote.clone(), |value| text(Some(value))),
            quote,
            display_symbol: native.clone(),
            tick_size: decimal(field("PRICE_FILTER", "tickSize").unwrap_or(&zero))?,
            lot_size: decimal(field("LOT_SIZE", "stepSize").unwrap_or(&zero))?,
            min_qty: decimal(field("LOT_SIZE", "minQty").unwrap_or(&zero))?,
            max_qty: optional_decimal(field("LOT_SIZE", "maxQty"))?,
            min_notional: optional_decimal(field("MIN_NOTIONAL", "notional"))?,
            contract_multiplier: Decimal::ONE,
            linear: true,
            status: status(&text(symbol.get("status"))),
            funding_interval_hours: Some(
                hours.get(&native).copied().unwrap_or(DEFAULT_FUNDING_HOURS),
            ),
            max_leverage: None,
            asset_class: asset_class(symbol),
            source: "binance.rest",
            as_of_ms: now_ms,
            name: None,
            calendar: "24x7",
            listing_exchange: None,
            tick_ladder: Vec::new(),
        }
        .into_value(),
    ))
}

/// Returns the contract status of a Binance spot symbol `status`; delisted
/// pairs show `BREAK`.
fn spot_status(status: &str) -> &'static str {
    match status {
        "TRADING" => "TRADING",
        "HALT" => "HALTED",
        "BREAK" => "DELISTED",
        "PRE_TRADING" => "PRE_LAUNCH",
        _ => "UNKNOWN",
    }
}

/// Converts one spot `exchangeInfo` `symbol` fetched at `now_ms`.
fn parse_spot_symbol(symbol: &Value, now_ms: u64) -> Result<Value, MarketError> {
    let filters: HashMap<String, &Value> = symbol
        .get("filters")
        .and_then(Value::as_array)
        .map(|filters| {
            filters
                .iter()
                .map(|filter| (text(filter.get("filterType")), filter))
                .collect()
        })
        .unwrap_or_default();
    let field = |filter: &str, name: &str| filters.get(filter).and_then(|f| f.get(name));
    // Python's `filters.get("NOTIONAL") or filters.get("MIN_NOTIONAL")`.
    let notional = filters
        .get("NOTIONAL")
        .or_else(|| filters.get("MIN_NOTIONAL"))
        .and_then(|f| f.get("minNotional"));
    let zero = Value::String("0".into());
    let native = required(symbol, "symbol")?;
    let base = canonical_coin(&required(symbol, "baseAsset")?);
    let quote = required(symbol, "quoteAsset")?.to_uppercase();
    Ok(Body {
        venue: Venue::Binance,
        market_type: MarketType::Spot,
        venue_market_id: native.clone(),
        canonical_base: base.clone(),
        settlement: quote.clone(),
        quote,
        display_symbol: native,
        tick_size: decimal(field("PRICE_FILTER", "tickSize").unwrap_or(&zero))?,
        lot_size: decimal(field("LOT_SIZE", "stepSize").unwrap_or(&zero))?,
        min_qty: decimal(field("LOT_SIZE", "minQty").unwrap_or(&zero))?,
        max_qty: optional_decimal(field("LOT_SIZE", "maxQty"))?,
        min_notional: optional_decimal(notional)?,
        contract_multiplier: Decimal::ONE,
        linear: true,
        status: spot_status(&text(symbol.get("status"))),
        funding_interval_hours: None,
        max_leverage: None,
        asset_class: coin_class(&base),
        source: "binance.rest",
        as_of_ms: now_ms,
        name: None,
        calendar: "24x7",
        listing_exchange: None,
        tick_ladder: Vec::new(),
    }
    .into_value())
}

/// Converts the spot `exchangeInfo` reply `info` fetched at `now_ms` to
/// contract bodies.
pub fn parse_spot(info: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    let symbols = info
        .get("symbols")
        .and_then(Value::as_array)
        .ok_or(MarketError::Unavailable)?;
    let bodies = symbols
        .iter()
        .map(|symbol| parse_spot_symbol(symbol, now_ms))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(super::unique(bodies))
}

/// Converts the `info` (`exchangeInfo`) and `funding` (`fundingInfo`)
/// replies fetched at `now_ms` to contract bodies, perpetuals only.
pub fn parse(info: &Value, funding: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    let hours = funding_hours(funding)?;
    let symbols = info
        .get("symbols")
        .and_then(Value::as_array)
        .ok_or(MarketError::Unavailable)?;
    let mut bodies = Vec::new();
    for symbol in symbols {
        if let Some(body) = parse_symbol(symbol, &hours, now_ms)? {
            bodies.push(body);
        }
    }
    Ok(super::unique(bodies))
}

/// Lists Binance USDⓈ-M perpetuals and, with a spot origin, spot pairs.
pub struct BinanceListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// REST origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Spot REST origin, such as [`SPOT_ORIGIN`]; `None` lists no spot.
    spot_origin: Option<String>,
    /// Spot pairs of the last successful spot listing.
    spot: Mutex<Vec<Value>>,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl BinanceListing {
    /// Lists perpetuals from `origin`, stamping fetch times with `clock`.
    /// Returns Unavailable when the HTTP client cannot initialize.
    pub fn new(origin: impl Into<String>, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            client: http::client()?,
            origin: origin.into(),
            spot_origin: None,
            spot: Mutex::default(),
            clock,
        })
    }

    /// Returns the listing that also lists spot pairs from `spot_origin`.
    #[must_use]
    pub fn with_spot_origin(mut self, spot_origin: impl Into<String>) -> Self {
        self.spot_origin = Some(spot_origin.into());
        self
    }
}

impl VenueListing for BinanceListing {
    /// Returns Binance.
    fn venue(&self) -> Venue {
        Venue::Binance
    }

    /// Fetches `exchangeInfo` and `fundingInfo`, and the spot
    /// `exchangeInfo` when a spot origin is set, and parses them.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let info_url = format!("{}/fapi/v1/exchangeInfo", self.origin);
            let funding_url = format!("{}/fapi/v1/fundingInfo", self.origin);
            let (info, funding) = futures_util::try_join!(
                get_json(&self.client, &info_url, &[]),
                get_json(&self.client, &funding_url, &[]),
            )?;
            let mut bodies = parse(&info, &funding, self.clock.now_ms())?;
            if let Some(spot_origin) = &self.spot_origin {
                let spot_url = format!("{spot_origin}/api/v3/exchangeInfo");
                let listed = match get_json(&self.client, &spot_url, &[]).await {
                    Ok(spot) => parse_spot(&spot, self.clock.now_ms()),
                    Err(err) => Err(err),
                };
                let mut kept = self.spot.lock().unwrap_or_else(PoisonError::into_inner);
                match listed {
                    Ok(spot) => *kept = spot,
                    Err(err) => eprintln!("binance spot listing failed: {err}"),
                }
                bodies.extend(kept.iter().cloned());
            }
            Ok(bodies)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};

    /// Lists the recorded perpetuals and the sample spot pairs like the
    /// Python adapter.
    #[test]
    fn matches_python_goldens() {
        let info: Value = serde_json::from_str(include_str!(
            "../../../../joseph-market-engine/fixtures/venues/binance/exchange_info.json"
        ))
        .unwrap();
        let funding: Value = serde_json::from_str(include_str!(
            "../../../../joseph-market-engine/fixtures/venues/binance/funding_info.json"
        ))
        .unwrap();
        let spot: Value = serde_json::from_str(include_str!(
            "../../fixtures/binance/spot_exchange_info.json"
        ))
        .unwrap();
        let mut bodies = parse(&info, &funding, NOW_MS).unwrap();
        bodies.extend(parse_spot(&spot, NOW_MS).unwrap());
        assert!(
            bodies
                .iter()
                .any(|body| body["instrument_id"] == "binance:spot:BTCUSDT")
        );
        assert!(
            bodies
                .iter()
                .any(|body| body["instrument_id"] == "binance:perp:BTCUSDT")
        );
        assert_matches(
            &bodies,
            include_str!("../../fixtures/listings/binance.json"),
        );
    }

    /// Takes listed funding intervals and skips dated contracts.
    #[test]
    fn reads_funding_and_skips_dated_contracts() {
        let info = serde_json::json!({"symbols": [
            {"symbol": "GTCUSDT", "contractType": "PERPETUAL", "status": "PENDING_TRADING",
             "baseAsset": "GTC", "quoteAsset": "USDT", "underlyingType": "COIN", "filters": []},
            {"symbol": "BTCUSDT_261225", "contractType": "CURRENT_QUARTER", "status": "TRADING",
             "baseAsset": "BTC", "quoteAsset": "USDT", "filters": []},
        ]});
        let funding = serde_json::json!([{"symbol": "GTCUSDT", "fundingIntervalHours": 4}]);
        let bodies = parse(&info, &funding, 1).unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["funding_interval_hours"], serde_json::json!(4.0));
        assert_eq!(bodies[0]["status"], "PRE_LAUNCH");
        assert_eq!(bodies[0]["tick_size"], "0");
        assert_eq!(bodies[0]["key"]["settlement"], "USDT");
    }
}
