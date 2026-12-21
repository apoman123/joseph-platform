// SPDX-License-Identifier: MIT
//! Validated `{origin}.{transport}[.delayed][.adjusted]` provenance labels
//! for market observations.
//!
//! The origin is the listing venue for venue-published data, or the data
//! provider (Alpaca, Fugle, FRED, Yahoo) that delivered an exchange's data.
//! The optional `.delayed` suffix marks a source that publishes with a delay
//! (Yahoo Finance), so its data is never presented as real time. The optional
//! `.adjusted` suffix marks historical OHLC normalized for corporate actions,
//! as the Python service labels it. The optional `.agg{timeframe}` suffix,
//! last, marks bars the engine folded from shorter native bars of that
//! timeframe, such as `coinbase.rest.agg1h` for Coinbase's `4h`.

use crate::{instrument::Venue, timeframe::Timeframe};
use serde::{Deserialize, Serialize, Serializer};
use std::fmt::{self, Display};
use std::str::FromStr;

/// Suffix of a label whose historical prices were normalized.
const ADJUSTED: &str = "adjusted";
/// Suffix of a label whose source publishes with a delay.
const DELAYED: &str = "delayed";
/// Prefix of the suffix naming the child timeframe of aggregated bars.
const AGGREGATED: &str = "agg";

/// Venue interface that delivered an observation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Transport {
    /// A request/response HTTP endpoint, including polling.
    Rest,
    /// A pushed WebSocket stream.
    WebSocket,
    /// A published CSV download, such as the US Treasury yield curves.
    Csv,
    /// Generated in process by the deterministic DEMO venue; the label is
    /// the bare origin, `mock`, as the Python service writes it.
    Synthetic,
    /// Seconds bars the engine built from the venue's live public trade
    /// stream, labelled `{origin}.trades` as the Python service writes it.
    Trades,
    /// Seconds bars the engine built from the venue's REST trade history,
    /// labelled `{origin}.trades.rest`.
    TradesRest,
    /// Intraday minutes the engine recorded from the exchanges' Market
    /// Information System (MIS) quote feed, labelled `{origin}.mis`
    /// (`twse.mis`, `tpex.mis`) as the Python service's MIS recorder
    /// stamps them.
    Mis,
}

impl Transport {
    /// Every transport written as a label suffix, in label order.
    const ALL: [Self; 6] = [
        Self::Rest,
        Self::WebSocket,
        Self::Csv,
        Self::Trades,
        Self::TradesRest,
        Self::Mis,
    ];

    /// Returns the label suffix for this transport.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rest => "rest",
            Self::WebSocket => "ws",
            Self::Csv => "csv",
            Self::Synthetic => "synthetic",
            Self::Trades => "trades",
            Self::TradesRest => "trades.rest",
            Self::Mis => "mis",
        }
    }
}

/// Data provider that redistributes exchange data under its own label.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Provider {
    /// Alpaca market data for US stocks and ETFs.
    Alpaca,
    /// Fugle market data for Taiwan stocks and ETFs.
    Fugle,
    /// Federal Reserve Economic Data observations.
    Fred,
    /// Yahoo Finance's public chart and quote endpoints (delayed; personal,
    /// non-commercial use only).
    Yahoo,
}

impl Provider {
    /// Every provider in label order.
    const ALL: [Self; 4] = [Self::Alpaca, Self::Fugle, Self::Fred, Self::Yahoo];

    /// Returns the lowercase label token for this provider.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Alpaca => "alpaca",
            Self::Fugle => "fugle",
            Self::Fred => "fred",
            Self::Yahoo => "yahoo",
        }
    }
}

/// Venue or data provider whose interface supplied an observation.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Origin {
    /// The listing venue's own interface.
    Venue(Venue),
    /// A data provider redistributing the venue's data.
    Provider(Provider),
}

impl Origin {
    /// Returns the lowercase label token for this origin.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Venue(venue) => venue.as_str(),
            Self::Provider(provider) => provider.as_str(),
        }
    }
}

/// Reason a string is not a supported provenance label.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error(
    "expected a {{origin}}.rest, {{origin}}.ws or {{origin}}.csv source label, optionally with .delayed, .adjusted and .agg{{timeframe}}"
)]
pub struct SourceError;

/// Origin and transport that produced a candle or batch, such as
/// `binance.rest`, `fugle.rest.adjusted` or `yahoo.rest.delayed`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(try_from = "String")]
pub struct Source {
    /// Venue or provider whose interface supplied the data.
    origin: Origin,
    /// Interface kind at the origin.
    transport: Transport,
    /// Whether historical prices were normalized for corporate actions.
    adjusted: bool,
    /// Whether the source publishes its data with a delay.
    delayed: bool,
    /// Native timeframe the engine folded these bars from, if any.
    aggregated: Option<Timeframe>,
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
    /// The deterministic DEMO venue's own label, `mock`.
    pub const MOCK: Self = Self::new(Venue::Mock, Transport::Synthetic);

    /// Builds the label for data from `venue` over `transport`.
    pub const fn new(venue: Venue, transport: Transport) -> Self {
        Self {
            origin: Origin::Venue(venue),
            transport,
            adjusted: false,
            delayed: false,
            aggregated: None,
        }
    }

    /// Builds the label for data that `provider` delivered over `transport`.
    pub const fn provider(provider: Provider, transport: Transport) -> Self {
        Self {
            origin: Origin::Provider(provider),
            transport,
            adjusted: false,
            delayed: false,
            aggregated: None,
        }
    }

    /// Returns this label marked as corporate-action normalized history.
    #[must_use]
    pub const fn adjusted(self) -> Self {
        Self {
            adjusted: true,
            ..self
        }
    }

    /// Returns this label marked as data from a delayed source.
    #[must_use]
    pub const fn delayed(self) -> Self {
        Self {
            delayed: true,
            ..self
        }
    }

    /// Returns this label marked as bars the engine folded from native
    /// bars of `child`, as Python's `aggregated_source` labels them.
    #[must_use]
    pub const fn aggregated(self, child: Timeframe) -> Self {
        Self {
            aggregated: Some(child),
            ..self
        }
    }

    /// Returns the native timeframe these bars were folded from, or None
    /// for bars the source published itself.
    pub const fn aggregated_from(self) -> Option<Timeframe> {
        self.aggregated
    }

    /// Returns whether the source publishes its data with a delay.
    pub const fn is_delayed(self) -> bool {
        self.delayed
    }

    /// Returns the venue whose interface supplied the data, or None when a
    /// data provider delivered it.
    pub const fn venue(self) -> Option<Venue> {
        match self.origin {
            Origin::Venue(venue) => Some(venue),
            Origin::Provider(_) => None,
        }
    }

    /// Returns the venue or provider that supplied the data.
    pub const fn origin(self) -> Origin {
        self.origin
    }

    /// Returns the interface kind that supplied the data.
    pub const fn transport(self) -> Transport {
        self.transport
    }

    /// Returns whether historical prices were normalized for corporate actions.
    pub const fn is_adjusted(self) -> bool {
        self.adjusted
    }
}

impl FromStr for Source {
    type Err = SourceError;

    /// Parses `value` as `{origin}.{transport}` with optional `.delayed` and
    /// `.adjusted` suffixes in that order and an optional last
    /// `.agg{timeframe}`, where the origin is a v1 venue or a known data
    /// provider, or as the DEMO venue's bare `mock` label.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value == Venue::Mock.as_str() {
            return Ok(Self::MOCK);
        }
        let mut parts = value.split('.');
        let (Some(origin), Some(transport)) = (parts.next(), parts.next()) else {
            return Err(SourceError);
        };
        let mut suffixes: Vec<&str> = parts.collect();
        // Trade-built REST bars carry a two-token transport, `trades.rest`.
        let transport = if transport == "trades" && suffixes.first() == Some(&"rest") {
            suffixes.remove(0);
            Transport::TradesRest.as_str()
        } else {
            transport
        };
        let aggregated = match suffixes
            .last()
            .and_then(|last| last.strip_prefix(AGGREGATED))
        {
            Some(child) => {
                let child =
                    serde_json::from_value::<Timeframe>(child.into()).map_err(|_| SourceError)?;
                suffixes.pop();
                Some(child)
            }
            None => None,
        };
        let (delayed, adjusted) = match suffixes.as_slice() {
            [] => (false, false),
            [DELAYED] => (true, false),
            [ADJUSTED] => (false, true),
            [DELAYED, ADJUSTED] => (true, true),
            _ => return Err(SourceError),
        };
        let transport = Transport::ALL
            .into_iter()
            .find(|candidate| candidate.as_str() == transport)
            .ok_or(SourceError)?;
        let origin = match origin.parse::<Venue>() {
            Ok(venue) => Origin::Venue(venue),
            Err(_) => Origin::Provider(
                Provider::ALL
                    .into_iter()
                    .find(|provider| provider.as_str() == origin)
                    .ok_or(SourceError)?,
            ),
        };
        Ok(Self {
            origin,
            transport,
            adjusted,
            delayed,
            aggregated,
        })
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
        if self.transport == Transport::Synthetic {
            return formatter.write_str(self.origin.as_str());
        }
        write!(
            formatter,
            "{}.{}",
            self.origin.as_str(),
            self.transport.as_str()
        )?;
        if self.delayed {
            write!(formatter, ".{DELAYED}")?;
        }
        if self.adjusted {
            write!(formatter, ".{ADJUSTED}")?;
        }
        if let Some(child) = self.aggregated {
            write!(formatter, ".{AGGREGATED}{child}")?;
        }
        Ok(())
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

    /// Keeps the v1 strings and accepts the Python adapters' labels.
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
            (
                "fugle.rest.adjusted",
                Source::provider(Provider::Fugle, Transport::Rest).adjusted(),
            ),
            (
                "alpaca.ws",
                Source::provider(Provider::Alpaca, Transport::WebSocket),
            ),
            (
                "fred.rest",
                Source::provider(Provider::Fred, Transport::Rest),
            ),
            ("treasury.csv", Source::new(Venue::Treasury, Transport::Csv)),
            (
                "yahoo.rest.delayed",
                Source::provider(Provider::Yahoo, Transport::Rest).delayed(),
            ),
            (
                "yahoo.rest.delayed.adjusted",
                Source::provider(Provider::Yahoo, Transport::Rest)
                    .delayed()
                    .adjusted(),
            ),
            ("twse.rest", Source::new(Venue::Twse, Transport::Rest)),
            ("twse.mis", Source::new(Venue::Twse, Transport::Mis)),
            ("tpex.mis", Source::new(Venue::Tpex, Transport::Mis)),
            ("mock", Source::MOCK),
            (
                "binance.trades",
                Source::new(Venue::Binance, Transport::Trades),
            ),
            (
                "binance.trades.rest",
                Source::new(Venue::Binance, Transport::TradesRest),
            ),
            ("mock.trades", Source::new(Venue::Mock, Transport::Trades)),
            (
                "coinbase.rest.agg1h",
                Source::new(Venue::Coinbase, Transport::Rest).aggregated(Timeframe::Hour),
            ),
            (
                "binance.ws.agg5m",
                Source::BINANCE_WS.aggregated(Timeframe::FiveMinutes),
            ),
            (
                "yahoo.rest.delayed.agg1d",
                Source::provider(Provider::Yahoo, Transport::Rest)
                    .delayed()
                    .aggregated(Timeframe::Day),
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
        let fugle = Source::provider(Provider::Fugle, Transport::Rest);
        assert_eq!(fugle.venue(), None);
        assert!(!fugle.is_adjusted() && fugle.adjusted().is_adjusted());
        assert!(!fugle.is_delayed() && fugle.delayed().is_delayed());
        assert_eq!(Source::BINANCE_REST.venue(), Some(Venue::Binance));
    }

    /// Rejects labels with unknown origins, transports or suffixes.
    #[test]
    fn rejects_unknown_labels() {
        for text in [
            "binance",
            "binance.grpc",
            "ftx.rest",
            "BINANCE.rest",
            "replay",
            ".ws",
            "fugle.rest.raw",
            "fugle.rest.adjusted.adjusted",
            "fugle.adjusted",
            "yahoo.rest.adjusted.delayed",
            "yahoo.rest.delayed.delayed",
            "yahoo.delayed",
            "mock.synthetic",
            "treasury",
            "binance.rest.trades",
            "binance.trades.ws",
            "binance.rest.agg7m",
            "binance.rest.agg1h.adjusted",
            "binance.agg1h",
            "binance.rest.agg",
        ] {
            assert_eq!(text.parse::<Source>(), Err(SourceError), "{text}");
        }
    }
}
