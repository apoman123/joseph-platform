// SPDX-License-Identifier: AGPL-3.0-only
//! v1 `OrderBook` and `Funding` wire objects of the market contract.

use crate::{Instrument, Source};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// One `[price, base_quantity]` level, encoded as two decimal strings.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BookLevel(
    /// Level price in the instrument's quote asset.
    #[serde(with = "rust_decimal::serde::str")]
    pub Decimal,
    /// Nonnegative resting quantity in the base asset.
    #[serde(with = "rust_decimal::serde::str")]
    pub Decimal,
);

/// Order book built from a snapshot plus validated increments. A stale book
/// must never price real slippage.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct OrderBook<I = Instrument, S = Source> {
    /// Exact instrument identity.
    pub instrument_id: I,
    /// Last applied venue sequence or update ID, if the venue numbers them.
    pub venue_sequence: Option<u64>,
    /// Venue time of the last applied snapshot or increment in UTC epoch milliseconds.
    pub snapshot_ts_ms: u64,
    /// Local receipt time of the last applied message in UTC epoch milliseconds.
    pub received_at_ms: u64,
    /// Bid levels, best (highest) first.
    pub bids: Vec<BookLevel>,
    /// Ask levels, best (lowest) first.
    pub asks: Vec<BookLevel>,
    /// Number of levels on the longer side.
    pub depth: u64,
    /// True when the book is out of sync, crossed, disconnected or too old.
    pub stale: bool,
    /// Venue and transport that supplied the levels.
    pub source: S,
    /// Whether the book matched a venue checksum; None when the venue has none.
    pub checksum_verified: Option<bool>,
}

/// Whether a funding rate is forecast or already paid.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum FundingKind {
    /// The venue's forecast for the next payment.
    #[serde(rename = "PREDICTED")]
    Predicted,
    /// A rate already applied at a funding time.
    #[serde(rename = "SETTLED")]
    Settled,
}

/// Funding rate of a perpetual; `normalized_8h_pct` is for comparison only.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Funding<I = Instrument, S = Source> {
    /// Exact instrument identity.
    pub instrument_id: I,
    /// Rate per interval as a fraction.
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    /// Hours between payments.
    pub interval_hours: u32,
    /// `rate * 100 * 8 / interval_hours`.
    #[serde(with = "rust_decimal::serde::str")]
    pub normalized_8h_pct: Decimal,
    /// Forecast or settled rate.
    pub kind: FundingKind,
    /// Time the rate applies in UTC epoch milliseconds.
    pub effective_time_ms: u64,
    /// Next payment time in UTC epoch milliseconds, if known.
    pub next_funding_ms: Option<u64>,
    /// Provenance label such as `hyperliquid.rest`.
    pub source: S,
    /// Observation time in UTC epoch milliseconds.
    pub as_of_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes levels as string pairs and keeps the v1 field names.
    #[test]
    fn serializes_the_v1_order_book() {
        let book = OrderBook {
            instrument_id: "hyperliquid:perp:BTC".parse::<Instrument>().unwrap(),
            venue_sequence: None,
            snapshot_ts_ms: 2,
            received_at_ms: 3,
            bids: vec![BookLevel(Decimal::new(597_800, 1), Decimal::new(5, 2))],
            asks: vec![],
            depth: 1,
            stale: false,
            source: "hyperliquid.ws".parse::<Source>().unwrap(),
            checksum_verified: None,
        };
        let json = serde_json::to_value(&book).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "instrument_id": "hyperliquid:perp:BTC", "venue_sequence": null,
                "snapshot_ts_ms": 2, "received_at_ms": 3, "bids": [["59780.0", "0.05"]],
                "asks": [], "depth": 1, "stale": false, "source": "hyperliquid.ws",
                "checksum_verified": null,
            })
        );
    }
}
