// SPDX-License-Identifier: AGPL-3.0-only
//! Local L2 order books kept from venue snapshots and sequenced increments.
//!
//! A [`LocalBook`] replaces its levels on a snapshot and applies increments
//! under the venue's [`SequenceRule`]. A sequence gap, a crossed book or an
//! invalid level leaves the book out of sync: it keeps its last levels for
//! display, reports itself stale and needs a fresh snapshot. Each side is
//! bounded to a fixed number of levels.

use joseph_contracts::{BookLevel, Instrument, OrderBook, Source};
use rust_decimal::Decimal;
use std::{cmp::Reverse, collections::BTreeMap};

/// Most levels per side requested from or kept by any book.
pub const MAX_DEPTH: usize = 1_000;

/// One `(price, base quantity)` level; a zero quantity in an increment
/// removes the price.
pub type Level = (Decimal, Decimal);

/// How a venue numbers the increments that follow a snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SequenceRule {
    /// Each increment carries the previous ID plus one, as Bybit's `u` does.
    /// An older ID is ignored and any other ID is a gap.
    Contiguous,
    /// Binance spot `depthUpdate`: an increment ending at or before the book
    /// ID is old; one starting after the ID plus one is a gap.
    Bridged,
    /// Binance USD-M `depthUpdate`: the first increment must straddle the
    /// snapshot ID and every later `pu` must equal the previous `u`.
    Chained,
    /// Every message is a full snapshot, as on Hyperliquid's `l2Book`. An
    /// older snapshot is ignored and increments are rejected.
    SnapshotsOnly,
}

/// A full replacement of both sides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BookSnapshot {
    /// Bid levels in any order; zero quantities are skipped.
    pub bids: Vec<Level>,
    /// Ask levels in any order; zero quantities are skipped.
    pub asks: Vec<Level>,
    /// Venue update ID of the snapshot, if the venue numbers its updates.
    pub sequence: Option<u64>,
    /// Venue time in UTC epoch milliseconds.
    pub venue_ts_ms: u64,
    /// Local receipt time in UTC epoch milliseconds.
    pub received_at_ms: u64,
}

/// Absolute quantities for changed prices, numbered by the venue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BookDelta {
    /// First update ID covered (`U` on Binance, `u` on Bybit).
    pub first: u64,
    /// Last update ID covered (`u` on both venues).
    pub last: u64,
    /// Last update ID of the previous increment (`pu` on Binance USD-M).
    pub prev: Option<u64>,
    /// Changed bid levels.
    pub bids: Vec<Level>,
    /// Changed ask levels.
    pub asks: Vec<Level>,
    /// Venue time in UTC epoch milliseconds.
    pub venue_ts_ms: u64,
    /// Local receipt time in UTC epoch milliseconds.
    pub received_at_ms: u64,
}

/// A normalized venue book message.
#[derive(Clone, Debug, PartialEq)]
pub enum BookUpdate {
    /// Replaces the book.
    Snapshot(BookSnapshot),
    /// Changes some levels.
    Delta(BookDelta),
}

/// Outcome of a message that kept the book in sync.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Applied {
    /// The message changed the book.
    Changed,
    /// The message was older than the book and was dropped.
    Ignored,
}

/// Why the book lost sync and needs a new snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum OutOfSync {
    /// An increment arrived before any snapshot or after the book lost sync.
    #[error("order book has no snapshot")]
    NoSnapshot,
    /// An increment's IDs do not continue the book.
    #[error("order book sequence gap")]
    Gap,
    /// The best bid reached the best ask.
    #[error("order book is crossed")]
    Crossed,
    /// A level had a nonpositive price or a negative quantity.
    #[error("order book level is invalid")]
    InvalidLevel,
    /// A snapshot-only feed sent an increment.
    #[error("unexpected order book increment")]
    UnexpectedDelta,
}

/// One instrument's order book with sequence validation and bounded depth.
#[derive(Clone, Debug)]
pub struct LocalBook {
    /// Venue numbering rule.
    rule: SequenceRule,
    /// Most levels kept per side.
    max_levels: usize,
    /// Bid quantities keyed by descending price.
    bids: BTreeMap<Reverse<Decimal>, Decimal>,
    /// Ask quantities keyed by ascending price.
    asks: BTreeMap<Decimal, Decimal>,
    /// Last applied venue update ID.
    sequence: Option<u64>,
    /// Whether the levels follow the venue without a known gap.
    synced: bool,
    /// Whether an increment has been applied since the last snapshot.
    bridged: bool,
    /// Venue time of the last applied message.
    venue_ts_ms: u64,
    /// Receipt time of the last applied message.
    received_at_ms: u64,
    /// Count of losses of sync.
    resyncs: u64,
}

impl LocalBook {
    /// Creates an empty, unsynced book that follows `rule` and keeps at most
    /// `max_levels` levels per side, clamped to 1..=[`MAX_DEPTH`].
    pub fn new(rule: SequenceRule, max_levels: usize) -> Self {
        Self {
            rule,
            max_levels: max_levels.clamp(1, MAX_DEPTH),
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            sequence: None,
            synced: false,
            bridged: false,
            venue_ts_ms: 0,
            received_at_ms: 0,
            resyncs: 0,
        }
    }

    /// Returns whether the book follows the venue without a known gap.
    pub const fn is_synced(&self) -> bool {
        self.synced
    }

    /// Returns the last applied venue update ID.
    pub const fn sequence(&self) -> Option<u64> {
        self.sequence
    }

    /// Returns how many times the book lost sync.
    pub const fn resyncs(&self) -> u64 {
        self.resyncs
    }

    /// Returns the receipt time of the last applied message, or zero.
    pub const fn received_at_ms(&self) -> u64 {
        self.received_at_ms
    }

    /// Returns whether the book has never received a snapshot.
    pub fn is_empty(&self) -> bool {
        self.received_at_ms == 0 && self.bids.is_empty() && self.asks.is_empty()
    }

    /// Marks the book out of sync, for example after a disconnect, keeping
    /// its last levels for display until the next snapshot.
    pub fn invalidate(&mut self) {
        if self.synced {
            self.synced = false;
            self.resyncs += 1;
        }
    }

    /// Applies `update` under the book's rule. Returns whether it changed
    /// the book, or the reason the book is now out of sync.
    pub fn apply(&mut self, update: BookUpdate) -> Result<Applied, OutOfSync> {
        let outcome = match update {
            BookUpdate::Snapshot(snapshot) => self.replace(snapshot),
            BookUpdate::Delta(delta) => self.merge(delta),
        };
        if outcome.is_err() {
            self.invalidate();
        }
        outcome
    }

    /// Replaces both sides with `snapshot` unless a snapshot-only feed
    /// delivered an older one. Rejects invalid levels and a crossed result.
    fn replace(&mut self, snapshot: BookSnapshot) -> Result<Applied, OutOfSync> {
        if self.rule == SequenceRule::SnapshotsOnly
            && self.synced
            && snapshot.venue_ts_ms < self.venue_ts_ms
        {
            return Ok(Applied::Ignored);
        }
        check_levels(&snapshot.bids)?;
        check_levels(&snapshot.asks)?;
        self.bids = snapshot
            .bids
            .into_iter()
            .filter(|(_, quantity)| !quantity.is_zero())
            .map(|(price, quantity)| (Reverse(price), quantity))
            .collect();
        self.asks = snapshot
            .asks
            .into_iter()
            .filter(|(_, quantity)| !quantity.is_zero())
            .collect();
        self.sequence = snapshot.sequence;
        self.venue_ts_ms = snapshot.venue_ts_ms;
        self.received_at_ms = snapshot.received_at_ms;
        self.bridged = false;
        self.finish()
    }

    /// Applies `delta` when its IDs continue the book under the rule.
    fn merge(&mut self, delta: BookDelta) -> Result<Applied, OutOfSync> {
        if !self.synced {
            return Err(OutOfSync::NoSnapshot);
        }
        let id = match (self.rule, self.sequence) {
            (SequenceRule::SnapshotsOnly, _) => return Err(OutOfSync::UnexpectedDelta),
            (_, None) => return Err(OutOfSync::NoSnapshot),
            (_, Some(id)) => id,
        };
        if delta.first > delta.last {
            return Err(OutOfSync::Gap);
        }
        match self.rule {
            SequenceRule::Contiguous => {
                if delta.last <= id {
                    return Ok(Applied::Ignored);
                }
                if delta.first != id + 1 {
                    return Err(OutOfSync::Gap);
                }
            }
            SequenceRule::Bridged => {
                if delta.last <= id {
                    return Ok(Applied::Ignored);
                }
                if delta.first > id + 1 {
                    return Err(OutOfSync::Gap);
                }
            }
            SequenceRule::Chained if self.bridged => {
                if delta.last <= id {
                    return Ok(Applied::Ignored);
                }
                if delta.prev != Some(id) {
                    return Err(OutOfSync::Gap);
                }
            }
            SequenceRule::Chained => {
                if delta.last < id {
                    return Ok(Applied::Ignored);
                }
                if delta.first > id {
                    return Err(OutOfSync::Gap);
                }
            }
            SequenceRule::SnapshotsOnly => return Err(OutOfSync::UnexpectedDelta),
        }
        check_levels(&delta.bids)?;
        check_levels(&delta.asks)?;
        for (price, quantity) in delta.bids {
            if quantity.is_zero() {
                self.bids.remove(&Reverse(price));
            } else {
                self.bids.insert(Reverse(price), quantity);
            }
        }
        for (price, quantity) in delta.asks {
            if quantity.is_zero() {
                self.asks.remove(&price);
            } else {
                self.asks.insert(price, quantity);
            }
        }
        self.sequence = Some(delta.last);
        self.venue_ts_ms = delta.venue_ts_ms;
        self.received_at_ms = delta.received_at_ms;
        self.bridged = true;
        self.finish()
    }

    /// Trims each side to the depth bound and checks that the book is not
    /// crossed, marking it synced when it is valid.
    fn finish(&mut self) -> Result<Applied, OutOfSync> {
        while self.bids.len() > self.max_levels {
            self.bids.pop_last();
        }
        while self.asks.len() > self.max_levels {
            self.asks.pop_last();
        }
        if self.crossed() {
            return Err(OutOfSync::Crossed);
        }
        self.synced = true;
        Ok(Applied::Changed)
    }

    /// Returns whether the best bid is at or above the best ask.
    fn crossed(&self) -> bool {
        match (self.bids.first_key_value(), self.asks.first_key_value()) {
            (Some((Reverse(bid), _)), Some((ask, _))) => bid >= ask,
            _ => false,
        }
    }

    /// Returns the v1 view of the best `depth` levels per side for
    /// `instrument` from `source` at UTC `now_ms`. The view is stale when the
    /// book is out of sync, crossed or older than `stale_after_ms`.
    pub fn view(
        &self,
        instrument: &Instrument,
        source: Source,
        depth: usize,
        now_ms: u64,
        stale_after_ms: u64,
    ) -> OrderBook {
        let bids: Vec<_> = self
            .bids
            .iter()
            .take(depth)
            .map(|(Reverse(price), quantity)| BookLevel(*price, *quantity))
            .collect();
        let asks: Vec<_> = self
            .asks
            .iter()
            .take(depth)
            .map(|(price, quantity)| BookLevel(*price, *quantity))
            .collect();
        let stale = !self.synced
            || self.crossed()
            || now_ms.saturating_sub(self.received_at_ms) > stale_after_ms;
        OrderBook {
            instrument_id: instrument.clone(),
            venue_sequence: self.sequence,
            snapshot_ts_ms: self.venue_ts_ms,
            received_at_ms: self.received_at_ms,
            depth: bids.len().max(asks.len()) as u64,
            bids,
            asks,
            stale,
            source,
            checksum_verified: None,
        }
    }
}

/// Rejects `levels` holding a nonpositive price or a negative quantity.
fn check_levels(levels: &[Level]) -> Result<(), OutOfSync> {
    if levels
        .iter()
        .any(|(price, quantity)| *price <= Decimal::ZERO || *quantity < Decimal::ZERO)
    {
        return Err(OutOfSync::InvalidLevel);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a level from integer `price` and `quantity`.
    fn level(price: i64, quantity: i64) -> Level {
        (Decimal::from(price), Decimal::from(quantity))
    }

    /// Builds a snapshot with `bids`, `asks` and `sequence` received at `at`.
    fn snapshot(bids: &[Level], asks: &[Level], sequence: Option<u64>, at: u64) -> BookUpdate {
        BookUpdate::Snapshot(BookSnapshot {
            bids: bids.to_vec(),
            asks: asks.to_vec(),
            sequence,
            venue_ts_ms: at,
            received_at_ms: at,
        })
    }

    /// Builds an increment covering `first..=last` after `prev` with `bids` and `asks`.
    fn delta(
        first: u64,
        last: u64,
        prev: Option<u64>,
        bids: &[Level],
        asks: &[Level],
    ) -> BookUpdate {
        BookUpdate::Delta(BookDelta {
            first,
            last,
            prev,
            bids: bids.to_vec(),
            asks: asks.to_vec(),
            venue_ts_ms: 1_000 + last,
            received_at_ms: 1_000 + last,
        })
    }

    /// Returns the instrument used by the views.
    fn instrument() -> Instrument {
        "bybit:perp:BTCUSDT".parse().unwrap()
    }

    /// Returns a five-level view of `book` at `now_ms` with a 5 s age limit.
    fn view(book: &LocalBook, now_ms: u64) -> OrderBook {
        book.view(&instrument(), "bybit.ws".parse().unwrap(), 5, now_ms, 5_000)
    }

    /// Applies a snapshot and contiguous increments, removing zero quantities.
    #[test]
    fn applies_snapshot_and_contiguous_deltas() {
        let mut book = LocalBook::new(SequenceRule::Contiguous, 50);
        assert!(view(&book, 0).stale);
        let applied = book.apply(snapshot(
            &[level(99, 1), level(98, 2), level(97, 0)],
            &[level(101, 1), level(102, 3)],
            Some(10),
            1_000,
        ));
        assert_eq!(applied, Ok(Applied::Changed));
        assert_eq!(
            book.apply(delta(
                11,
                11,
                None,
                &[level(100, 5), level(98, 0)],
                &[level(101, 4)]
            )),
            Ok(Applied::Changed)
        );
        assert_eq!(
            book.apply(delta(10, 10, None, &[level(97, 1)], &[])),
            Ok(Applied::Ignored)
        );
        let view = view(&book, 1_100);
        assert!(!view.stale);
        assert_eq!(view.venue_sequence, Some(11));
        assert_eq!(
            view.bids,
            [
                BookLevel(100.into(), 5.into()),
                BookLevel(99.into(), 1.into())
            ]
        );
        assert_eq!(
            view.asks,
            [
                BookLevel(101.into(), 4.into()),
                BookLevel(102.into(), 3.into())
            ]
        );
        assert_eq!(view.depth, 2);
        assert_eq!(view.snapshot_ts_ms, 1_011);
    }

    /// Treats a skipped ID as a gap, keeps the levels stale and resyncs on a snapshot.
    #[test]
    fn gaps_leave_the_book_out_of_sync_until_a_snapshot() {
        let mut book = LocalBook::new(SequenceRule::Contiguous, 50);
        book.apply(snapshot(&[level(99, 1)], &[level(101, 1)], Some(10), 1_000))
            .unwrap();
        assert_eq!(
            book.apply(delta(12, 12, None, &[level(100, 1)], &[])),
            Err(OutOfSync::Gap)
        );
        assert!(!book.is_synced());
        assert_eq!(book.resyncs(), 1);
        let stale = view(&book, 1_001);
        assert!(stale.stale);
        assert_eq!(stale.bids, [BookLevel(99.into(), 1.into())]);
        assert_eq!(
            book.apply(delta(13, 13, None, &[], &[])),
            Err(OutOfSync::NoSnapshot)
        );
        assert_eq!(book.resyncs(), 1);
        book.apply(snapshot(&[level(98, 1)], &[level(101, 1)], Some(40), 2_000))
            .unwrap();
        assert!(book.is_synced());
        assert_eq!(
            book.apply(delta(41, 41, None, &[], &[])),
            Ok(Applied::Changed)
        );
    }

    /// Follows the Binance spot rule: drops old updates and bridges the snapshot ID.
    #[test]
    fn bridges_binance_spot_updates() {
        let mut book = LocalBook::new(SequenceRule::Bridged, 50);
        book.apply(snapshot(&[level(99, 1)], &[level(101, 1)], Some(100), 0))
            .unwrap();
        assert_eq!(
            book.apply(delta(90, 100, None, &[], &[])),
            Ok(Applied::Ignored)
        );
        assert_eq!(
            book.apply(delta(95, 105, None, &[level(100, 1)], &[])),
            Ok(Applied::Changed)
        );
        assert_eq!(
            book.apply(delta(106, 110, None, &[], &[])),
            Ok(Applied::Changed)
        );
        assert_eq!(
            book.apply(delta(112, 115, None, &[], &[])),
            Err(OutOfSync::Gap)
        );
    }

    /// Follows the Binance USD-M rule: a straddling first update, then `pu` chaining.
    #[test]
    fn chains_binance_perpetual_updates() {
        let mut book = LocalBook::new(SequenceRule::Chained, 50);
        book.apply(snapshot(&[level(99, 1)], &[level(101, 1)], Some(100), 0))
            .unwrap();
        assert_eq!(
            book.apply(delta(80, 99, Some(79), &[], &[])),
            Ok(Applied::Ignored)
        );
        assert_eq!(
            book.apply(delta(98, 104, Some(97), &[], &[])),
            Ok(Applied::Changed)
        );
        assert_eq!(
            book.apply(delta(105, 109, Some(104), &[], &[])),
            Ok(Applied::Changed)
        );
        assert_eq!(
            book.apply(delta(105, 109, Some(104), &[], &[])),
            Ok(Applied::Ignored)
        );
        assert_eq!(
            book.apply(delta(111, 115, Some(110), &[], &[])),
            Err(OutOfSync::Gap)
        );
        let mut late = LocalBook::new(SequenceRule::Chained, 50);
        late.apply(snapshot(&[level(99, 1)], &[level(101, 1)], Some(100), 0))
            .unwrap();
        assert_eq!(
            late.apply(delta(101, 104, Some(100), &[], &[])),
            Err(OutOfSync::Gap)
        );
    }

    /// Rejects crossed snapshots and increments that cross the book.
    #[test]
    fn rejects_crossed_books() {
        let mut book = LocalBook::new(SequenceRule::Contiguous, 50);
        assert_eq!(
            book.apply(snapshot(&[level(101, 1)], &[level(101, 1)], Some(1), 0)),
            Err(OutOfSync::Crossed)
        );
        assert!(view(&book, 0).stale);
        book.apply(snapshot(&[level(99, 1)], &[level(101, 1)], Some(1), 0))
            .unwrap();
        assert_eq!(
            book.apply(delta(2, 2, None, &[level(102, 1)], &[])),
            Err(OutOfSync::Crossed)
        );
        assert!(view(&book, 0).stale);
        assert_eq!(
            book.apply(snapshot(&[level(-1, 1)], &[], Some(5), 0)),
            Err(OutOfSync::InvalidLevel)
        );
    }

    /// Keeps only the best levels of each side.
    #[test]
    fn bounds_the_depth() {
        let mut book = LocalBook::new(SequenceRule::Contiguous, 3);
        let bids: Vec<_> = (90..100).map(|price| level(price, 1)).collect();
        let asks: Vec<_> = (101..111).map(|price| level(price, 1)).collect();
        book.apply(snapshot(&bids, &asks, Some(1), 0)).unwrap();
        book.apply(delta(2, 2, None, &[level(80, 1)], &[level(120, 1)]))
            .unwrap();
        let view = book.view(&instrument(), "bybit.ws".parse().unwrap(), 10, 0, 5_000);
        let prices = |levels: &[BookLevel]| levels.iter().map(|level| level.0).collect::<Vec<_>>();
        assert_eq!(prices(&view.bids), [99.into(), 98.into(), 97.into()]);
        assert_eq!(prices(&view.asks), [101.into(), 102.into(), 103.into()]);
        assert_eq!(LocalBook::new(SequenceRule::Bridged, 0).max_levels, 1);
        assert_eq!(
            LocalBook::new(SequenceRule::Bridged, 9_999).max_levels,
            MAX_DEPTH
        );
    }

    /// Replaces snapshot-only books, ignores older snapshots and rejects increments.
    #[test]
    fn handles_snapshot_only_feeds_and_age() {
        let mut book = LocalBook::new(SequenceRule::SnapshotsOnly, 20);
        book.apply(snapshot(&[level(99, 1)], &[level(101, 1)], None, 2_000))
            .unwrap();
        assert_eq!(
            book.apply(snapshot(&[level(98, 1)], &[level(101, 1)], None, 1_000)),
            Ok(Applied::Ignored)
        );
        assert!(!view(&book, 7_000).stale);
        assert!(view(&book, 7_001).stale);
        assert_eq!(
            book.apply(delta(1, 1, None, &[], &[])),
            Err(OutOfSync::UnexpectedDelta)
        );
        book.invalidate();
        assert_eq!(book.resyncs(), 1);
    }
}
