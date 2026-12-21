// SPDX-License-Identifier: MIT
//! Instrument discovery: each venue's tradable instruments as contract
//! `Instrument` bodies, parsed exactly as the Python Market service's
//! adapters parse them (`list_instruments`), so the Rust catalog can be
//! refreshed from the venues like the Python instrument registry.
//!
//! A [`VenueListing`] lists one venue. The parsers follow Python's
//! conventions: decimals are parsed exactly (JSON numbers through their
//! literal text) and written without trailing zeros, Python's truthiness
//! decides fallbacks (an empty string or a zero minimum quantity falls back
//! to the lot size), and a venue listing one native ID twice keeps the last
//! row at the first row's position. Bodies are returned unfiltered; the
//! catalog skips IDs outside the contract alphabet.

pub mod binance;
pub mod bitget;
pub mod bybit;
pub mod coinbase;
pub mod deriv;
pub mod directory;
pub mod hyperliquid;
pub mod kraken;
pub mod lighter;
pub mod mexc;
pub mod okx;
pub mod tpex;
pub mod treasury;
pub mod twse;

use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::MarketError;
use rust_decimal::Decimal;
use serde_json::{Number, Value, json};
use std::{collections::HashMap, str::FromStr};

pub use binance::BinanceListing;
pub use bitget::BitgetListing;
pub use bybit::BybitListing;
pub use coinbase::CoinbaseListing;
pub use deriv::DerivListing;
pub use directory::DirectoryListing;
pub use hyperliquid::HyperliquidListing;
pub use kraken::KrakenListing;
pub use lighter::LighterListing;
pub use mexc::MexcListing;
pub use okx::OkxListing;
pub use tpex::TpexListing;
pub use treasury::TreasuryListing;
pub use twse::TwseListing;

/// Largest listing response accepted (Binance's `exchangeInfo` and Kraken's
/// `AssetPairs` run to several megabytes).
const MAX_LISTING_BYTES: usize = 32 * 1024 * 1024;

/// Port listing one venue's instruments.
pub trait VenueListing: Send + Sync {
    /// Returns the venue listed.
    fn venue(&self) -> Venue;

    /// Fetches the venue's instruments as contract `Instrument` bodies, or
    /// returns the venue or parsing failure.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>>;
}

/// Base assets that are tokens or contracts on real-world assets (Python
/// `public_venue.RWA_BASES`).
const RWA_BASES: [&str; 6] = ["PAXG", "XAUT", "XAU", "XAG", "XPT", "XPD"];

/// Returns the common ticker of an exchange asset `code` (Python
/// `public_venue.canonical_coin`): upper case, Kraken's `XBT` as `BTC`
/// and `XDG` as `DOGE`.
pub(crate) fn canonical_coin(code: &str) -> String {
    let upper = code.trim().to_uppercase();
    match upper.as_str() {
        "XBT" => "BTC".into(),
        "XDG" => "DOGE".into(),
        _ => upper,
    }
}

/// Returns the asset class of a crypto-venue listing with base `coin`:
/// `RWA` for real-world-asset tokens, else `CRYPTO`.
pub(crate) fn coin_class(coin: &str) -> &'static str {
    if RWA_BASES.contains(&canonical_coin(coin).as_str()) {
        "RWA"
    } else {
        "CRYPTO"
    }
}

/// Returns `value` when Python would treat it as true: not null, false,
/// zero, an empty string or an empty array or object.
pub(crate) fn truthy(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(members) => !members.is_empty(),
    })
}

/// Returns the member `field` of `row` when it is truthy.
pub(crate) fn get<'a>(row: &'a Value, field: &str) -> Option<&'a Value> {
    truthy(row.get(field))
}

/// Returns `value` as Python's `str()` writes it: a string as is, a number
/// in its JSON text, `None` for null and `True`/`False` for booleans.
pub(crate) fn text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(other) => other.to_string(),
    }
}

/// Returns the required member `field` of `row` as text, or Unavailable.
pub(crate) fn required(row: &Value, field: &str) -> Result<String, MarketError> {
    match row.get(field) {
        None => Err(MarketError::Unavailable),
        value => Ok(text(value)),
    }
}

/// Parses the venue number `value` exactly, as Python's `to_decimal`:
/// a string (trimmed) or a JSON number through its literal text. Booleans,
/// non-finite and malformed values return Unavailable.
pub(crate) fn decimal(value: &Value) -> Result<Decimal, MarketError> {
    let literal = match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => return Err(MarketError::Unavailable),
    };
    Decimal::from_str(&literal)
        .or_else(|_| Decimal::from_scientific(&literal))
        .map_err(|_| MarketError::Unavailable)
}

/// Parses an optional venue number: None for a missing, null or empty
/// value, as Python's `to_optional_decimal`.
pub(crate) fn optional_decimal(value: Option<&Value>) -> Result<Option<Decimal>, MarketError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(value) => decimal(value).map(Some),
    }
}

/// Returns `value` unless it is None or zero, which Python treats as false.
pub(crate) fn nonzero(value: Option<Decimal>) -> Option<Decimal> {
    value.filter(|value| !value.is_zero())
}

/// Returns `10^exponent` exactly (Python `base.pow10`), or Unavailable
/// beyond the decimal range.
pub(crate) fn pow10(exponent: i64) -> Result<Decimal, MarketError> {
    if exponent >= 0 {
        let power = u32::try_from(exponent).map_err(|_| MarketError::Unavailable)?;
        10_i64
            .checked_pow(power)
            .map(Decimal::from)
            .ok_or(MarketError::Unavailable)
    } else {
        let scale = u32::try_from(-exponent).map_err(|_| MarketError::Unavailable)?;
        Decimal::try_new(1, scale).map_err(|_| MarketError::Unavailable)
    }
}

/// Writes `value` as a contract decimal string, as Python's
/// `format_decimal`: no trailing zeros and no exponent.
pub(crate) fn format(value: Decimal) -> String {
    if value.is_zero() {
        "0".into()
    } else {
        value.normalize().to_string()
    }
}

/// Writes the optional `value` as a contract decimal string or null.
fn format_optional(value: Option<Decimal>) -> Value {
    value.map_or(Value::Null, |value| Value::String(format(value)))
}

/// One rung of a price-dependent tick ladder (Python `TickStep`): prices
/// at or above `min_price` use `tick_size`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TickStep {
    /// Lowest price the rung applies to.
    pub min_price: Decimal,
    /// Price increment at those prices.
    pub tick_size: Decimal,
}

/// The fields of a venue's contract `Instrument` body.
pub(crate) struct Body {
    /// Venue listing the instrument.
    pub venue: Venue,
    /// Product type.
    pub market_type: MarketType,
    /// Native market ID in the canonical ID.
    pub venue_market_id: String,
    /// Common base ticker.
    pub canonical_base: String,
    /// Quote asset.
    pub quote: String,
    /// Settlement asset.
    pub settlement: String,
    /// Human-facing symbol.
    pub display_symbol: String,
    /// Price increment.
    pub tick_size: Decimal,
    /// Quantity increment.
    pub lot_size: Decimal,
    /// Smallest order quantity.
    pub min_qty: Decimal,
    /// Largest order quantity, if published.
    pub max_qty: Option<Decimal>,
    /// Smallest order notional, if published.
    pub min_notional: Option<Decimal>,
    /// Base units per contract.
    pub contract_multiplier: Decimal,
    /// Whether the contract is quote-margined.
    pub linear: bool,
    /// Contract `InstrumentStatus`.
    pub status: &'static str,
    /// Funding interval in hours, if any.
    pub funding_interval_hours: Option<f64>,
    /// Largest leverage, if published.
    pub max_leverage: Option<Decimal>,
    /// Contract `AssetClass`.
    pub asset_class: &'static str,
    /// Provenance label, such as `binance.rest`.
    pub source: &'static str,
    /// Fetch time in UTC epoch milliseconds.
    pub as_of_ms: u64,
    /// Issuer or series name in English, if the venue publishes one.
    pub name: Option<String>,
    /// Session calendar id: `24x7` for crypto venues, `XNYS` for the US
    /// exchanges (Python `calendar_code`).
    pub calendar: &'static str,
    /// Exchange that lists the security, null for crypto venues.
    pub listing_exchange: Option<String>,
    /// Price-dependent tick ladder, empty when `tick_size` applies at
    /// every price (Python `tick_ladder`).
    pub tick_ladder: Vec<TickStep>,
}

impl Body {
    /// Returns the contract `Instrument` object, as Python's
    /// `Instrument.to_contract` writes a crypto listing.
    pub(crate) fn into_value(self) -> Value {
        let funding = self
            .funding_interval_hours
            .and_then(Number::from_f64)
            .map_or(Value::Null, Value::Number);
        json!({
            "instrument_id": format!(
                "{}:{}:{}",
                self.venue.as_str(),
                self.market_type.as_str(),
                self.venue_market_id
            ),
            "key": {
                "venue": self.venue.as_str(),
                "market_type": self.market_type.as_str(),
                "venue_market_id": self.venue_market_id,
                "canonical_base": self.canonical_base,
                "quote": self.quote,
                "settlement": self.settlement,
                "instrument_version": 1,
            },
            "display_symbol": self.display_symbol,
            "tick_size": format(self.tick_size),
            "lot_size": format(self.lot_size),
            "min_qty": format(self.min_qty),
            "max_qty": format_optional(self.max_qty),
            "min_notional": format_optional(self.min_notional),
            "contract_multiplier": format(self.contract_multiplier),
            "linear": self.linear,
            "status": self.status,
            "funding_interval_hours": funding,
            "max_leverage": format_optional(self.max_leverage),
            "asset_class": self.asset_class,
            "source": self.source,
            "as_of_ms": self.as_of_ms,
            "calendar": self.calendar,
            "listing_exchange": self.listing_exchange.map_or(Value::Null, Value::String),
            "tick_ladder": self
                .tick_ladder
                .iter()
                .map(|step| {
                    json!({
                        "min_price": format(step.min_price),
                        "tick_size": format(step.tick_size),
                    })
                })
                .collect::<Vec<Value>>(),
            "price_limit_pct": null,
            "board_lot": null,
            "name": self.name.map_or(Value::Null, Value::String),
            "local_name": null,
        })
    }
}

/// Keeps one body per native market ID as Python's adapter cache does: the
/// last row of an ID, at the position of its first.
pub(crate) fn unique(bodies: Vec<Value>) -> Vec<Value> {
    let mut position: HashMap<String, usize> = HashMap::new();
    let mut rows: Vec<Value> = Vec::with_capacity(bodies.len());
    for body in bodies {
        let id = body
            .pointer("/key/venue_market_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match position.get(&id) {
            Some(index) => rows[*index] = body,
            None => {
                position.insert(id, rows.len());
                rows.push(body);
            }
        }
    }
    rows
}

/// Reads `url` with `query` as JSON through the bounded `client`; non-2xx
/// replies and malformed JSON return Unavailable, throttles RateLimited.
pub(crate) async fn get_json(
    client: &reqwest::Client,
    url: &str,
    query: &[(&str, String)],
) -> Result<Value, MarketError> {
    http::fetch_json(client.get(url).query(query), MAX_LISTING_BYTES).await
}

/// Posts the JSON `body` to `url` and reads the JSON reply, failing like
/// [`get_json`].
pub(crate) async fn post_json(
    client: &reqwest::Client,
    url: &str,
    body: &Value,
) -> Result<Value, MarketError> {
    http::fetch_json(client.post(url).json(body), MAX_LISTING_BYTES).await
}

#[cfg(test)]
pub(crate) mod golden {
    //! Comparison of parsed bodies with the Python goldens of
    //! `tools/market_listing_goldens.py`.

    use serde_json::Value;
    use std::collections::BTreeMap;

    /// Fetch time of the goldens.
    pub const NOW_MS: u64 = 1_795_277_530_000;

    /// Returns the bodies of golden document `text` keyed by instrument ID,
    /// with the count of bodies.
    fn keyed(bodies: &[Value]) -> BTreeMap<String, Value> {
        bodies
            .iter()
            .map(|body| {
                (
                    body["instrument_id"].as_str().unwrap().to_owned(),
                    body.clone(),
                )
            })
            .collect()
    }

    /// Asserts that `bodies` equal the Python golden `text` field by field.
    pub fn assert_matches(bodies: &[Value], text: &str) {
        let golden: Value = serde_json::from_str(text).unwrap();
        let expected = golden["instruments"].as_array().unwrap();
        assert_eq!(bodies.len(), expected.len());
        let (rust, python) = (keyed(bodies), keyed(expected));
        assert_eq!(
            rust.keys().collect::<Vec<_>>(),
            python.keys().collect::<Vec<_>>()
        );
        for (id, body) in &python {
            assert_eq!(&rust[id], body, "{id}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses and writes decimals and truthiness like Python.
    #[test]
    fn follows_python_value_rules() {
        assert_eq!(format(decimal(&json!("0.10")).unwrap()), "0.1");
        assert_eq!(format(decimal(&json!(" 25.00 ")).unwrap()), "25");
        assert_eq!(format(decimal(&json!(1e-5)).unwrap()), "0.00001");
        assert_eq!(format(decimal(&json!("1E-8")).unwrap()), "0.00000001");
        assert_eq!(format(decimal(&json!("0.000")).unwrap()), "0");
        assert!(decimal(&json!(true)).is_err());
        assert!(decimal(&json!("abc")).is_err());
        assert_eq!(optional_decimal(Some(&json!(""))).unwrap(), None);
        assert_eq!(nonzero(Some(Decimal::ZERO)), None);
        assert_eq!(format(pow10(-6).unwrap()), "0.000001");
        assert_eq!(format(pow10(2).unwrap()), "100");
        assert!(truthy(Some(&json!("0"))).is_some());
        assert!(truthy(Some(&json!(0))).is_none());
        assert!(truthy(Some(&json!(""))).is_none());
        assert_eq!(text(Some(&json!(480))), "480");
        assert_eq!(canonical_coin(" xbt "), "BTC");
        assert_eq!(coin_class("paxg"), "RWA");
        let body = |id: &str, tick: &str| json!({"key": {"venue_market_id": id}, "tick": tick});
        let rows = unique(vec![body("A", "1"), body("B", "1"), body("A", "2")]);
        assert_eq!(rows, [body("A", "2"), body("B", "1")]);
    }
}
