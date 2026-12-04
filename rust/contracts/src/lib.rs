// SPDX-License-Identifier: AGPL-3.0-only
//! Joseph v1 wire types for the Binance candle migration slice.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::fmt::{self, Display};
use std::str::FromStr;

/// Binance product family encoded in a canonical v1 instrument ID.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BinanceMarket {
    /// Cash market.
    Spot,
    /// USDⓈ-M perpetual market.
    Perpetual,
}

/// A Binance instrument distinguished by product family and exchange symbol.
#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq)]
#[serde(try_from = "String")]
pub struct Instrument {
    /// REST and WebSocket product family.
    market: BinanceMarket,
    /// Case-sensitive native symbol accepted in endpoint paths and queries.
    symbol: String,
}

impl Instrument {
    /// Returns the product family used to route this instrument.
    pub const fn market(&self) -> BinanceMarket {
        self.market
    }

    /// Returns the exact, case-sensitive symbol used by the exchange.
    pub fn symbol(&self) -> &str {
        &self.symbol
    }
}

impl FromStr for Instrument {
    type Err = &'static str;

    /// Parses `value` as a canonical Binance v1 ID. Rejects unknown product
    /// families and symbols outside 1–32 characters of ASCII letters, digits
    /// and underscores, with uppercase letters required.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (family, symbol) = value
            .strip_prefix("binance:")
            .and_then(|suffix| suffix.split_once(':'))
            .ok_or("expected a canonical Binance instrument ID")?;
        let market = match family {
            "spot" => BinanceMarket::Spot,
            "perp" => BinanceMarket::Perpetual,
            _ => return Err("unsupported Binance product family"),
        };
        if symbol.is_empty()
            || symbol.len() > 32
            || !symbol
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
        {
            return Err("invalid Binance symbol");
        }
        Ok(Self {
            market,
            symbol: symbol.into(),
        })
    }
}

impl TryFrom<String> for Instrument {
    type Error = &'static str;

    /// Validates the owned canonical ID `value`, returning a syntax error.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl Display for Instrument {
    /// Writes the canonical Joseph instrument ID to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let family = match self.market {
            BinanceMarket::Spot => "spot",
            BinanceMarket::Perpetual => "perp",
        };
        write!(formatter, "binance:{family}:{}", self.symbol)
    }
}

impl Serialize for Instrument {
    /// Writes the canonical ID as a string through `serializer`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

mod timeframe;
pub use timeframe::Timeframe;

/// Observation of one half-open UTC bar. Decimal fields use the v1 string encoding.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Candle<I = Instrument, T = Timeframe, S = Source> {
    /// Exact instrument identity.
    pub instrument_id: I,
    /// Width of the UTC bar.
    pub timeframe: T,
    /// Inclusive UTC epoch milliseconds.
    pub start_ms: u64,
    /// Exclusive UTC epoch milliseconds.
    pub end_ms: u64,
    /// Opening price in the instrument's quote asset.
    #[serde(with = "rust_decimal::serde::str")]
    pub open: Decimal,
    /// Highest price in the instrument's quote asset.
    #[serde(with = "rust_decimal::serde::str")]
    pub high: Decimal,
    /// Lowest price in the instrument's quote asset.
    #[serde(with = "rust_decimal::serde::str")]
    pub low: Decimal,
    /// Latest or closing price in the instrument's quote asset.
    #[serde(with = "rust_decimal::serde::str")]
    pub close: Decimal,
    /// Nonnegative volume in the base asset.
    #[serde(with = "rust_decimal::serde::str")]
    pub base_volume: Decimal,
    /// Optional nonnegative turnover in the quote asset.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub quote_turnover: Option<Decimal>,
    /// Optional count of trades in the bar.
    pub trade_count: Option<u64>,
    /// Optional taker-buy volume in the base asset.
    #[serde(default, with = "rust_decimal::serde::str_option")]
    pub taker_buy_base_volume: Option<Decimal>,
    /// Optional method for buy-volume attribution. Binance publishes `taker`.
    pub taker_buy_method: Option<BuyVolumeMethod>,
    /// True when the venue observation represents a closed bar.
    pub is_final: bool,
    /// Monotonic correction count within a stream.
    pub revision: u64,
    /// Venue and transport that produced the bar.
    pub source: S,
    /// Provenance state at receipt.
    pub feed_state: FeedState,
    /// Local receipt time in UTC epoch milliseconds.
    pub received_at_ms: u64,
    /// Optional exchange event time in UTC epoch milliseconds.
    pub event_ts_ms: Option<u64>,
}

/// Origin of the buy-side volume stored on a candle.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum BuyVolumeMethod {
    /// The exchange provides actual taker-buy volume.
    #[serde(rename = "taker")]
    Taker,
    /// Joseph inferred the aggressor against prevailing quotes.
    #[serde(rename = "classified")]
    Classified,
}

/// Provenance reported for Binance candles in the migration slice.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum Source {
    /// REST klines endpoint.
    #[serde(rename = "binance.rest")]
    Rest,
    /// Native candle stream.
    #[serde(rename = "binance.ws")]
    WebSocket,
    /// Synthetic bars using history semantics.
    #[serde(rename = "mock.rest")]
    FixtureRest,
    /// Synthetic bars using native stream semantics.
    #[serde(rename = "mock.ws")]
    FixtureWebSocket,
}

/// Provenance of a Joseph v1 market observation.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum FeedState {
    /// Data received from the configured venue interface.
    #[serde(rename = "LIVE")]
    Live,
    /// Recent observations obtained by polling.
    #[serde(rename = "POLL")]
    Poll,
    /// An observation loaded from a recording.
    #[serde(rename = "REPLAY")]
    Replay,
    /// Previously received data whose freshness window elapsed.
    #[serde(rename = "STALE")]
    Stale,
    /// Synthetic bars in the local migration UI.
    #[serde(rename = "DEMO")]
    Demo,
    /// The configured source could not supply an observation.
    #[serde(rename = "UNAVAILABLE")]
    Unavailable,
    /// The source is starting its connection.
    #[serde(rename = "CONNECTING")]
    Connecting,
}

/// v1 candle history with provenance and closed-bar coverage.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub struct CandleBatch<I = Instrument, T = Timeframe, S = Source> {
    /// Wire schema version, currently 1.
    pub schema_version: u8,
    /// Requested instrument.
    pub instrument_id: I,
    /// Requested bar interval.
    pub timeframe: T,
    /// Bars in ascending time order, possibly ending in an open bar.
    pub candles: Vec<Candle<I, T, S>>,
    /// Provenance state of the batch.
    pub feed_state: FeedState,
    /// Primary transport supplying the history batch.
    pub source: S,
    /// Request time in UTC epoch milliseconds.
    pub as_of_ms: u64,
    /// Whether all expected closed bars are present.
    pub complete: bool,
    /// Missing closed-bar intervals in ascending order.
    pub gaps: Vec<Gap>,
    /// Adjustment basis of the historical series. Older producers omit RAW.
    #[serde(default)]
    pub price_adjustment: PriceAdjustment,
    /// Optional normalization epoch in UTC milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_adjustment_epoch_ms: Option<u64>,
    /// Optional refresh deadline in UTC milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_adjustment_refresh_after_ms: Option<u64>,
}

/// Adjustment basis of a historical v1 candle batch.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum PriceAdjustment {
    /// Venue prices as delivered.
    #[serde(rename = "RAW")]
    #[default]
    Raw,
    /// Prices normalized for splits.
    #[serde(rename = "SPLIT")]
    Split,
    /// Prices normalized for all supported corporate actions.
    #[serde(rename = "ALL")]
    All,
}

/// A missing interval of closed bars in a dense series.
#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Gap {
    /// Inclusive UTC epoch milliseconds.
    pub from_ms: u64,
    /// Exclusive UTC epoch milliseconds.
    pub to_ms: u64,
}

/// Versioned market WebSocket message.
#[derive(Debug, Serialize)]
pub struct StreamEnvelope {
    /// Market event discriminator.
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// Identifier of the envelope.
    pub event_id: String,
    /// Wire schema version, currently 1.
    pub schema_version: u8,
    /// Connection sequence. Control envelopes use zero.
    pub sequence: u64,
    /// Envelope emission time in UTC epoch milliseconds.
    pub event_ts_ms: u64,
    /// Optional correlation identifier linking an event to its request.
    pub correlation_id: Option<String>,
    /// Optional candle channel key.
    pub channel: Option<String>,
    /// Event-specific JSON object.
    pub payload: Value,
}
