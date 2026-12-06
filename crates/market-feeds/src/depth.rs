// SPDX-License-Identifier: MIT
//! Level parsing and one-shot REST books shared by the order-book adapters.

use crate::normalize::exact_decimal;
use joseph_contracts::{Instrument, OrderBook, Source};
use joseph_market_core::{
    MarketError,
    book::{BookSnapshot, BookUpdate, Level, LocalBook, MAX_DEPTH, SequenceRule},
};

/// Parses `[price, quantity]` decimal-string pairs exactly. Returns
/// Unavailable for malformed numbers, a nonpositive price or a negative quantity.
pub(crate) fn levels(rows: &[(String, String)]) -> Result<Vec<Level>, MarketError> {
    rows.iter()
        .map(|(price, quantity)| {
            let level = (exact_decimal(price)?, exact_decimal(quantity)?);
            if level.0.is_sign_negative() || level.0.is_zero() || level.1.is_sign_negative() {
                return Err(MarketError::Unavailable);
            }
            Ok(level)
        })
        .collect()
}

/// Builds the v1 book of `instrument` from a REST `snapshot` labelled
/// `source`, keeping the best `depth` levels per side. Like the Python
/// service, a one-shot book is stale only when it is crossed.
pub(crate) fn rest_book(
    instrument: &Instrument,
    source: Source,
    snapshot: BookSnapshot,
    depth: usize,
) -> OrderBook {
    let received_at_ms = snapshot.received_at_ms;
    let mut book = LocalBook::new(SequenceRule::SnapshotsOnly, MAX_DEPTH);
    // A crossed snapshot keeps its levels and is reported as stale.
    let _ = book.apply(BookUpdate::Snapshot(snapshot));
    book.view(instrument, source, depth, received_at_ms, u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    /// Builds a decimal-string pair from `price` and `quantity`.
    fn row(price: &str, quantity: &str) -> (String, String) {
        (price.into(), quantity.into())
    }

    /// Parses exact pairs and rejects malformed or out-of-range levels.
    #[test]
    fn parses_levels_exactly() {
        let parsed = levels(&[row("59780.10", "0.0050"), row("1", "0")]).unwrap();
        assert_eq!(parsed[0], (Decimal::new(597_801, 1), Decimal::new(5, 3)));
        for bad in [
            row("0", "1"),
            row("-1", "1"),
            row("1", "-1"),
            row("1e3", "1"),
        ] {
            assert!(levels(&[bad]).is_err());
        }
    }

    /// Sorts and truncates a snapshot and flags a crossed one as stale.
    #[test]
    fn builds_rest_books() {
        let instrument: Instrument = "binance:perp:BTCUSDT".parse().unwrap();
        let source: Source = "binance.rest".parse().unwrap();
        let snapshot = |bid: i64| BookSnapshot {
            bids: vec![
                (Decimal::from(bid - 1), Decimal::ONE),
                (Decimal::from(bid), Decimal::ONE),
            ],
            asks: vec![(Decimal::from(101), Decimal::ONE)],
            sequence: Some(7),
            venue_ts_ms: 5,
            received_at_ms: 6,
            checksum: None,
        };
        let book = rest_book(&instrument, source, snapshot(100), 1);
        assert!(!book.stale);
        assert_eq!(book.bids.len(), 1);
        assert_eq!(book.bids[0].0, Decimal::from(100));
        assert_eq!(
            (
                book.venue_sequence,
                book.snapshot_ts_ms,
                book.received_at_ms
            ),
            (Some(7), 5, 6)
        );
        assert!(rest_book(&instrument, source, snapshot(102), 5).stale);
    }
}
