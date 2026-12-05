// SPDX-License-Identifier: MIT
//! Venue-scoped canonical instrument IDs in the `{venue}:{market_type}:{venue_market_id}` form.

use serde::{Deserialize, Serialize, Serializer};
use std::fmt::{self, Display};
use std::str::FromStr;

/// Longest native market ID accepted in a canonical instrument ID.
const MAX_MARKET_ID_LEN: usize = 64;

/// Market venue named in the v1 `Venue` contract.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Venue {
    /// Bybit, a crypto exchange.
    Bybit,
    /// OKX, a crypto exchange.
    Okx,
    /// Coinbase Exchange, a crypto exchange.
    Coinbase,
    /// Kraken, a crypto exchange.
    Kraken,
    /// Deriv, a synthetic-index and FX venue.
    Deriv,
    /// Binance, a crypto exchange.
    Binance,
    /// Hyperliquid, an on-chain perpetuals venue.
    Hyperliquid,
    /// Lighter, an on-chain perpetuals venue.
    Lighter,
    /// Bitget, a crypto exchange.
    Bitget,
    /// MEXC, a crypto exchange.
    Mexc,
    /// Taiwan Stock Exchange.
    Twse,
    /// Taipei Exchange mainboard.
    Tpex,
    /// Nasdaq.
    Nasdaq,
    /// New York Stock Exchange, including NYSE Arca and NYSE American listings.
    Nyse,
    /// Cboe BZX.
    Cboe,
    /// National Stock Exchange of India.
    Nse,
    /// US Treasury yield curve publisher.
    Treasury,
    /// Synthetic DEMO venue that is never tradable live.
    Mock,
}

impl Venue {
    /// Every venue in contract order.
    pub const ALL: [Self; 18] = [
        Self::Bybit,
        Self::Okx,
        Self::Coinbase,
        Self::Kraken,
        Self::Deriv,
        Self::Binance,
        Self::Hyperliquid,
        Self::Lighter,
        Self::Bitget,
        Self::Mexc,
        Self::Twse,
        Self::Tpex,
        Self::Nasdaq,
        Self::Nyse,
        Self::Cboe,
        Self::Nse,
        Self::Treasury,
        Self::Mock,
    ];

    /// Returns the lowercase contract token for this venue.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bybit => "bybit",
            Self::Okx => "okx",
            Self::Coinbase => "coinbase",
            Self::Kraken => "kraken",
            Self::Deriv => "deriv",
            Self::Binance => "binance",
            Self::Hyperliquid => "hyperliquid",
            Self::Lighter => "lighter",
            Self::Bitget => "bitget",
            Self::Mexc => "mexc",
            Self::Twse => "twse",
            Self::Tpex => "tpex",
            Self::Nasdaq => "nasdaq",
            Self::Nyse => "nyse",
            Self::Cboe => "cboe",
            Self::Nse => "nse",
            Self::Treasury => "treasury",
            Self::Mock => "mock",
        }
    }
}

impl FromStr for Venue {
    type Err = InstrumentIdError;

    /// Parses the exact lowercase contract token in `value`.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|venue| venue.as_str() == value)
            .ok_or(InstrumentIdError::UnknownVenue)
    }
}

impl Display for Venue {
    /// Writes the contract token to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Product type at a venue, named in the v1 `MarketType` contract.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MarketType {
    /// Perpetual swap or perpetual future.
    Perp,
    /// Cash market.
    Spot,
    /// Dated future.
    Future,
    /// Exchange-listed stock.
    Stock,
    /// Exchange-traded fund.
    Etf,
    /// Published, non-tradable rate series.
    Rate,
}

impl MarketType {
    /// Every market type in contract order.
    pub const ALL: [Self; 6] = [
        Self::Perp,
        Self::Spot,
        Self::Future,
        Self::Stock,
        Self::Etf,
        Self::Rate,
    ];

    /// Returns the lowercase contract token for this market type.
    pub const fn as_str(self) -> &'static str {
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

impl FromStr for MarketType {
    type Err = InstrumentIdError;

    /// Parses the exact lowercase contract token in `value`.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == value)
            .ok_or(InstrumentIdError::UnknownMarketType)
    }
}

impl Display for MarketType {
    /// Writes the contract token to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Reason a string is not a canonical instrument ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum InstrumentIdError {
    /// The text lacks the three colon-separated parts.
    #[error("expected a canonical {{venue}}:{{market_type}}:{{venue_market_id}} instrument ID")]
    Format,
    /// The venue is outside the v1 contract.
    #[error("unsupported venue in instrument ID")]
    UnknownVenue,
    /// The market type is outside the v1 contract.
    #[error("unsupported market type in instrument ID")]
    UnknownMarketType,
    /// The native market ID is empty, too long or has disallowed characters.
    #[error("invalid venue market ID in instrument ID")]
    InvalidMarketId,
}

/// A venue-scoped instrument. The same asset on two venues is two instruments.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(try_from = "String")]
pub struct Instrument {
    /// Venue that lists the instrument.
    venue: Venue,
    /// Product type at the venue.
    market_type: MarketType,
    /// Case-sensitive native market ID, such as `BTCUSDT` or `BTC-USD`.
    venue_market_id: String,
}

impl Instrument {
    /// Builds an instrument from `venue`, `market_type` and `venue_market_id`.
    /// Returns InvalidMarketId unless the ID has 1–64 ASCII letters, digits,
    /// dots, underscores, slashes or hyphens.
    pub fn new(
        venue: Venue,
        market_type: MarketType,
        venue_market_id: impl Into<String>,
    ) -> Result<Self, InstrumentIdError> {
        let venue_market_id = venue_market_id.into();
        if venue_market_id.is_empty()
            || venue_market_id.len() > MAX_MARKET_ID_LEN
            || !venue_market_id.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'/' | b'-')
            })
        {
            return Err(InstrumentIdError::InvalidMarketId);
        }
        Ok(Self {
            venue,
            market_type,
            venue_market_id,
        })
    }

    /// Returns the venue that lists this instrument.
    pub const fn venue(&self) -> Venue {
        self.venue
    }

    /// Returns the product type used to route this instrument.
    pub const fn market_type(&self) -> MarketType {
        self.market_type
    }

    /// Returns the exact, case-sensitive market ID used by the venue.
    pub fn venue_market_id(&self) -> &str {
        &self.venue_market_id
    }
}

impl FromStr for Instrument {
    type Err = InstrumentIdError;

    /// Parses `value` as a canonical instrument ID with the v1 contract's
    /// venue and market-type tokens and native ID syntax.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut parts = value.splitn(3, ':');
        let (Some(venue), Some(kind), Some(market_id)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(InstrumentIdError::Format);
        };
        Self::new(venue.parse()?, kind.parse()?, market_id)
    }
}

impl TryFrom<String> for Instrument {
    type Error = InstrumentIdError;

    /// Validates the owned canonical ID `value`, returning a syntax error.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl Display for Instrument {
    /// Writes the canonical Joseph instrument ID to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}:{}:{}",
            self.venue, self.market_type, self.venue_market_id
        )
    }
}

impl Serialize for Instrument {
    /// Writes the canonical ID as a string through `serializer`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps the existing Joseph IDs of the first-row crypto venues identical.
    #[test]
    fn round_trips_existing_crypto_ids() {
        for (text, venue, kind, market_id) in [
            (
                "binance:spot:BTCUSDT",
                Venue::Binance,
                MarketType::Spot,
                "BTCUSDT",
            ),
            (
                "binance:perp:BTCUSDT",
                Venue::Binance,
                MarketType::Perp,
                "BTCUSDT",
            ),
            (
                "bybit:spot:S_BTCUSDT",
                Venue::Bybit,
                MarketType::Spot,
                "S_BTCUSDT",
            ),
            (
                "bybit:perp:BTCUSDT",
                Venue::Bybit,
                MarketType::Perp,
                "BTCUSDT",
            ),
            (
                "okx:spot:BTC-USDT",
                Venue::Okx,
                MarketType::Spot,
                "BTC-USDT",
            ),
            (
                "okx:perp:BTC-USDT-SWAP",
                Venue::Okx,
                MarketType::Perp,
                "BTC-USDT-SWAP",
            ),
            (
                "coinbase:spot:BTC-USD",
                Venue::Coinbase,
                MarketType::Spot,
                "BTC-USD",
            ),
            (
                "kraken:spot:XBTUSD",
                Venue::Kraken,
                MarketType::Spot,
                "XBTUSD",
            ),
            ("tpex:etf:00679B", Venue::Tpex, MarketType::Etf, "00679B"),
        ] {
            let parsed: Instrument = text.parse().unwrap();
            assert_eq!(parsed.venue(), venue);
            assert_eq!(parsed.market_type(), kind);
            assert_eq!(parsed.venue_market_id(), market_id);
            assert_eq!(parsed.to_string(), text);
            let json = serde_json::to_string(&parsed).unwrap();
            assert_eq!(json, format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<Instrument>(&json).unwrap(), parsed);
        }
    }

    /// Rejects IDs outside the contract pattern with a specific reason.
    #[test]
    fn rejects_noncanonical_ids() {
        let long = format!("okx:spot:{}", "A".repeat(65));
        for (text, reason) in [
            ("BTCUSDT", InstrumentIdError::Format),
            ("binance:spot", InstrumentIdError::Format),
            ("Binance:spot:BTCUSDT", InstrumentIdError::UnknownVenue),
            ("ftx:spot:BTCUSDT", InstrumentIdError::UnknownVenue),
            ("binance:swap:BTCUSDT", InstrumentIdError::UnknownMarketType),
            ("binance:spot:", InstrumentIdError::InvalidMarketId),
            ("binance:spot:BTC USDT", InstrumentIdError::InvalidMarketId),
            ("binance:spot:BTC:USDT", InstrumentIdError::InvalidMarketId),
            (long.as_str(), InstrumentIdError::InvalidMarketId),
        ] {
            assert_eq!(text.parse::<Instrument>(), Err(reason), "{text}");
        }
        assert!(serde_json::from_str::<Instrument>("\"ftx:spot:BTC\"").is_err());
    }
}
