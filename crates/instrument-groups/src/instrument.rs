// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The instrument facts the resolver filters on, mirroring the contract
//! vocabulary in ``joseph/domain/instruments.py``: asset-class and market-type
//! strings are exactly the ``AssetClass`` / ``MarketType`` values the registry
//! reports.

use serde_json::{Value, json};

/// Asset class, exactly as the Python-domain ``AssetClass`` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AssetClass {
    /// Crypto-venue instrument (spot, perp or future).
    Crypto,
    /// Crypto-venue contract on a real-world asset.
    Rwa,
    /// Exchange-listed equity.
    Equity,
    /// Fixed-income instrument.
    Bond,
    /// Instrument the registry does not classify.
    Unknown,
}

impl AssetClass {
    /// The canonical string form used on the JSON contract.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Crypto => "CRYPTO",
            Self::Rwa => "RWA",
            Self::Equity => "EQUITY",
            Self::Bond => "BOND",
            Self::Unknown => "UNKNOWN",
        }
    }
}

impl std::str::FromStr for AssetClass {
    type Err = String;

    /// Parses case-insensitively; ``Err`` lists the accepted strings.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_uppercase().as_str() {
            "CRYPTO" => Ok(Self::Crypto),
            "RWA" => Ok(Self::Rwa),
            "EQUITY" => Ok(Self::Equity),
            "BOND" => Ok(Self::Bond),
            "UNKNOWN" => Ok(Self::Unknown),
            other => Err(format!(
                "unknown asset class {other:?}; expected CRYPTO, RWA, EQUITY, BOND or UNKNOWN"
            )),
        }
    }
}

/// Market type, exactly as the Python-domain ``MarketType`` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarketType {
    /// Perpetual future.
    Perp,
    /// Spot market.
    Spot,
    /// Dated future.
    Future,
    /// Exchange-listed stock.
    Stock,
    /// Exchange-listed ETF.
    Etf,
    /// Published, non-tradable rate series.
    Rate,
}

impl MarketType {
    /// The canonical string form used on the JSON contract.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Perp => "perp",
            Self::Spot => "spot",
            Self::Future => "future",
            Self::Stock => "stock",
            Self::Etf => "etf",
            Self::Rate => "rate",
        }
    }
}

impl std::str::FromStr for MarketType {
    type Err = String;

    /// Parses case-insensitively; ``Err`` lists the accepted strings.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "perp" => Ok(Self::Perp),
            "spot" => Ok(Self::Spot),
            "future" => Ok(Self::Future),
            "stock" => Ok(Self::Stock),
            "etf" => Ok(Self::Etf),
            "rate" => Ok(Self::Rate),
            other => Err(format!(
                "unknown market type {other:?}; expected perp, spot, future, stock, etf or rate"
            )),
        }
    }
}

/// One instrument as membership resolution sees it: the subset of a registry
/// row the group rules consume. ``id`` is the registry's canonical
/// ``venue:market_type:symbol`` string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstrumentInfo {
    /// Canonical id, ``venue:market_type:symbol``.
    pub id: String,
    /// Venue value (``binance``, ``twse``, ``nasdaq``, ...).
    pub venue: String,
    /// Venue market id / display symbol (``BTCUSDT``, ``2330``, ...).
    pub symbol: String,
    /// Asset class, shared vocabulary with the Python domain.
    pub asset_class: AssetClass,
    /// Market type, shared vocabulary with the Python domain.
    pub market_type: MarketType,
}

impl InstrumentInfo {
    /// Parses one registry-row JSON object; ``Err`` names the offending field.
    pub fn from_value(v: &Value) -> Result<Self, String> {
        let id = require_str(v, "id", "instrument")?;
        let venue = require_str(v, "venue", "instrument")?;
        let symbol = require_str(v, "symbol", "instrument")?;
        let asset_class = require_str(v, "asset_class", "instrument")?
            .parse()
            .map_err(|e: String| format!("instrument field 'asset_class': {e}"))?;
        let market_type = require_str(v, "market_type", "instrument")?
            .parse()
            .map_err(|e: String| format!("instrument field 'market_type': {e}"))?;
        Ok(Self {
            id,
            venue,
            symbol,
            asset_class,
            market_type,
        })
    }

    /// Serializes back to the JSON contract object.
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "venue": self.venue,
            "symbol": self.symbol,
            "asset_class": self.asset_class.as_str(),
            "market_type": self.market_type.as_str(),
        })
    }
}

/// Reads a required string field; ``Err`` names the field and its location.
pub(crate) fn require_str(v: &Value, field: &str, context: &str) -> Result<String, String> {
    v.get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{context} field {field:?} must be a string"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn asset_class_parses_case_insensitively_and_round_trips() {
        assert_eq!("crypto".parse::<AssetClass>().unwrap(), AssetClass::Crypto);
        assert_eq!("RWA".parse::<AssetClass>().unwrap(), AssetClass::Rwa);
        assert_eq!(AssetClass::Equity.as_str(), "EQUITY");
        assert_eq!(AssetClass::Bond.as_str(), "BOND");
        assert!("futures".parse::<AssetClass>().is_err());
    }

    #[test]
    fn market_type_parses_case_insensitively_and_rejects_unknown() {
        assert_eq!("PERP".parse::<MarketType>().unwrap(), MarketType::Perp);
        assert_eq!(MarketType::Rate.as_str(), "rate");
        assert_eq!(MarketType::Etf.as_str(), "etf");
        assert!("option".parse::<MarketType>().is_err());
    }

    #[test]
    fn instrument_info_parses_and_serializes_a_registry_row() {
        let row = json!({
            "id": "twse:stock:2330",
            "venue": "twse",
            "symbol": "2330",
            "asset_class": "EQUITY",
            "market_type": "stock",
        });
        let info = InstrumentInfo::from_value(&row).unwrap();
        assert_eq!(info.venue, "twse");
        assert_eq!(info.asset_class, AssetClass::Equity);
        assert_eq!(info.market_type, MarketType::Stock);
        assert_eq!(info.to_json(), row);
    }

    #[test]
    fn instrument_info_names_the_offending_field() {
        let row = json!({
            "id": "binance:spot:BTCUSDT",
            "venue": "binance",
            "symbol": "BTCUSDT",
            "asset_class": "STOCK",
            "market_type": "spot",
        });
        let err = InstrumentInfo::from_value(&row).unwrap_err();
        assert!(err.contains("asset_class"), "{err}");
    }
}
