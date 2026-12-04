// SPDX-License-Identifier: AGPL-3.0-only
//! Validated `{venue}.{transport}` provenance labels for market observations.

use crate::instrument::Venue;
use serde::{Deserialize, Serialize, Serializer};
use std::fmt::{self, Display};
use std::str::FromStr;

/// Venue interface that delivered an observation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Transport {
    /// A request/response HTTP endpoint, including polling.
    Rest,
    /// A pushed WebSocket stream.
    WebSocket,
}

impl Transport {
    /// Returns the label suffix for this transport.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rest => "rest",
            Self::WebSocket => "ws",
        }
    }
}

/// Reason a string is not a supported provenance label.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("expected a {{venue}}.rest or {{venue}}.ws source label")]
pub struct SourceError;

/// Venue and transport that produced a candle or batch, such as `binance.rest`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(try_from = "String")]
pub struct Source {
    /// Venue whose interface supplied the data.
    venue: Venue,
    /// Interface kind at the venue.
    transport: Transport,
}

impl Source {
    /// Binance REST klines.
    pub const BINANCE_REST: Self = Self::new(Venue::Binance, Transport::Rest);
    /// Binance native candle stream.
    pub const BINANCE_WS: Self = Self::new(Venue::Binance, Transport::WebSocket);
    /// Synthetic bars using history semantics.
    pub const MOCK_REST: Self = Self::new(Venue::Mock, Transport::Rest);
    /// Synthetic bars using native stream semantics.
    pub const MOCK_WS: Self = Self::new(Venue::Mock, Transport::WebSocket);

    /// Builds the label for data from `venue` over `transport`.
    pub const fn new(venue: Venue, transport: Transport) -> Self {
        Self { venue, transport }
    }

    /// Returns the venue whose interface supplied the data.
    pub const fn venue(self) -> Venue {
        self.venue
    }

    /// Returns the interface kind that supplied the data.
    pub const fn transport(self) -> Transport {
        self.transport
    }
}

impl FromStr for Source {
    type Err = SourceError;

    /// Parses `value` as `{venue}.rest` or `{venue}.ws` with a v1 venue token.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (venue, transport) = value.split_once('.').ok_or(SourceError)?;
        let transport = match transport {
            "rest" => Transport::Rest,
            "ws" => Transport::WebSocket,
            _ => return Err(SourceError),
        };
        Ok(Self::new(
            venue.parse().map_err(|_| SourceError)?,
            transport,
        ))
    }
}

impl TryFrom<String> for Source {
    type Error = SourceError;

    /// Validates the owned label `value`.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl Display for Source {
    /// Writes the dotted label to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}", self.venue, self.transport.as_str())
    }
}

impl Serialize for Source {
    /// Writes the dotted label as a string through `serializer`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps the v1 strings and accepts the Python adapters' venue labels.
    #[test]
    fn round_trips_wire_labels() {
        for (text, source) in [
            ("binance.rest", Source::BINANCE_REST),
            ("binance.ws", Source::BINANCE_WS),
            ("mock.rest", Source::MOCK_REST),
            ("mock.ws", Source::MOCK_WS),
            ("bybit.ws", Source::new(Venue::Bybit, Transport::WebSocket)),
            ("okx.rest", Source::new(Venue::Okx, Transport::Rest)),
            (
                "coinbase.rest",
                Source::new(Venue::Coinbase, Transport::Rest),
            ),
            (
                "kraken.ws",
                Source::new(Venue::Kraken, Transport::WebSocket),
            ),
        ] {
            assert_eq!(text.parse::<Source>(), Ok(source));
            assert_eq!(
                serde_json::to_string(&source).unwrap(),
                format!("\"{text}\"")
            );
            assert_eq!(
                serde_json::from_str::<Source>(&format!("\"{text}\"")).unwrap(),
                source
            );
        }
    }

    /// Rejects labels with unknown venues or transports.
    #[test]
    fn rejects_unknown_labels() {
        for text in [
            "binance",
            "binance.grpc",
            "ftx.rest",
            "BINANCE.rest",
            "replay",
            ".ws",
        ] {
            assert_eq!(text.parse::<Source>(), Err(SourceError), "{text}");
        }
    }
}
