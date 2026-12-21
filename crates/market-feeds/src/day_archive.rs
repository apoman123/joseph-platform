// SPDX-License-Identifier: MIT
//! Official per-day trade archives of the record venues, as the Python
//! service's `BinanceVision`, `BitgetArchive` and `LighterArchive` define
//! them.
//!
//! The trade recorder backfills past days of a record venue from its
//! archive: a day wholly in the past is downloaded, verified, folded into
//! archivable 1s aggregates with their whole-second coverage, and persisted
//! through the store's trade archive. The engine consumes the hook as a
//! trait object; the venue adapters in this crate implement it.
//!
//! Unlike Python's protocol, whose `import_day` writes through a sink the
//! recorder owns, [`DayArchive::import_day`] returns the folded day: the
//! crate direction runs the other way (the engine's recorder persists
//! through `joseph_market_store`), and a returned day stays testable
//! without a store.

use futures_util::future::BoxFuture;
use jiff::civil::Date;
use joseph_contracts::{Candle, Instrument, Venue};
use joseph_market_core::{MarketError, Span};

/// One imported archive day.
#[derive(Clone, Debug, PartialEq)]
pub struct DayImport {
    /// Archivable 1s aggregates of the day, ascending, stamped received at
    /// the request's receipt time.
    pub seconds: Vec<Candle>,
    /// Whole-second coverage the aggregates prove, `None` when no whole
    /// second lies inside the day.
    pub coverage: Option<Span>,
    /// False when the venue has not published the day.
    pub imported: bool,
}

/// The official per-day trade archive of one venue.
pub trait DayArchive: Send + Sync {
    /// The venue whose trades the archive holds.
    fn venue(&self) -> Venue;

    /// The capability note describing the archive.
    fn note(&self) -> &'static str;

    /// The archive day containing `ts_ms`, in the archive's time zone
    /// (UTC for Binance and Lighter, UTC+8 for Bitget).
    fn day_of(&self, ts_ms: u64) -> Date;

    /// The half-open `[start, end)` epoch milliseconds of an archive day.
    fn day_bounds(&self, day: Date) -> Span;

    /// Archives one complete past day of trades: downloads and verifies
    /// the day's files, folds its trades into archivable 1s aggregates
    /// with their coverage, and stamps the aggregates received at
    /// `received_ms`. `imported` is false when the venue has not published
    /// the day.
    fn import_day(
        &self,
        instrument: &Instrument,
        day: Date,
        received_ms: u64,
    ) -> BoxFuture<'_, Result<DayImport, MarketError>>;

    /// Deletes cached days before a retention cut-off and returns the
    /// number of cached days deleted.
    fn prune(&self, before_ms: u64) -> BoxFuture<'_, usize>;

    /// Releases the network resources of the archive.
    fn close(&self) -> BoxFuture<'_, ()>;
}
