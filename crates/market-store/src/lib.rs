// SPDX-License-Identifier: MIT
//! Market persistence for candles, coverage, the instrument catalog, the
//! alert and signal outboxes and the Terminal's workspace sets.
//!
//! [`SqlStore`] implements every port over one SQLx `Any` pool, so SQLite and
//! PostgreSQL share a code path. Tables that the Python Market service also
//! owns (`sparse_bars`, `sparse_bar_coverage`, `alert_outbox`,
//! `alert_subscriptions`, `signals` and `terminal_workspace_sets`) use the
//! same names, columns and
//! constraints that SQLAlchemy creates, so either service can read a database
//! the other wrote. The candle cache and the instrument catalog are new
//! tables owned by the Rust service.
//!
//! Both services create and change the schema through the same versioned
//! migrations ([`MIGRATIONS`], files shared with the Python package), so a
//! database migrated by either runtime is the same.

mod backtest_runs;
mod bodies;
mod candles;
mod catalog;
mod instrument_groups;
mod mcp_connections;
mod migrations;
mod outbox;
pub mod pyjson;
mod screener_setups;
mod scripts;
mod signals;
mod spans;
mod sparse;
mod sql;
mod subscriptions;
pub mod trade_archive;
mod url;
mod watchlists;
mod workspaces;

pub use backtest_runs::{BacktestRunRow, BacktestRunStore};
pub use bodies::{BodyRow, BodyStore, BodyTable, RowAfter, SignalCommit};
pub use catalog::CatalogEntry;
pub use instrument_groups::{UserGroupRow, UserGroupStore};
pub use joseph_contracts::{Candle, Instrument, MarketType, PriceAdjustment, Timeframe, Venue};
pub use joseph_schema_migrations::{MigrationError, Outcome as MigrationOutcome};
pub use mcp_connections::{
    ConnectionRecord, ConnectionStore, McpStoreError, McpStoreFuture, MemoryConnections,
    SqlConnections,
};
pub use migrations::CATALOG as MIGRATIONS;
pub use outbox::{DeliveryRecord, DeliveryStatus};
pub use screener_setups::{ScreenerSetupRow, ScreenerSetupStore};
pub use scripts::{ScriptSave, ScriptStore};
pub use signals::{SignalFilter, SignalRow};
pub use spans::{clip_spans, merge_spans, subtract_spans};
pub use sparse::SparseBar;
pub use sql::{Backend, SqlStore};
pub use subscriptions::{SubscriptionRow, SubscriptionStore, subscription_key};
pub use watchlists::{WatchlistRow, WatchlistStore};
pub use workspaces::{WorkspaceSetRow, WorkspaceStore};

use futures_util::future::BoxFuture;
use std::hash::{Hash, Hasher};

/// Boxed future returned by every store port method.
pub type StoreFuture<'a, T> = BoxFuture<'a, Result<T, StoreError>>;

/// Failure of a store operation.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The database rejected a statement or the connection failed. The
    /// message names the failure class only, never the URL or credentials.
    #[error("market store database error: {0}")]
    Database(String),
    /// The database cannot be brought to this release's schema: it is
    /// newer, an applied migration changed, or it is another database.
    #[error(transparent)]
    Schema(#[from] MigrationError),
    /// The database URL uses an unsupported scheme or form.
    #[error("unsupported market store URL; use sqlite or postgresql")]
    UnsupportedUrl,
    /// The caller supplied a value the store cannot persist.
    #[error("invalid market store input: {0}")]
    Invalid(String),
    /// A stored row could not be decoded into its domain type.
    #[error("corrupt market store row: {0}")]
    Corrupt(String),
}

impl From<sqlx::Error> for StoreError {
    /// Wraps `err` without its connection details, which may hold secrets.
    fn from(err: sqlx::Error) -> Self {
        let class = match &err {
            sqlx::Error::Database(db) => {
                return Self::Database(format!(
                    "{} (code {})",
                    db.message(),
                    db.code().as_deref().unwrap_or("unknown")
                ));
            }
            sqlx::Error::Configuration(_) => "configuration",
            sqlx::Error::Io(_) => "I/O",
            sqlx::Error::Tls(_) => "TLS",
            sqlx::Error::Protocol(_) => "protocol",
            sqlx::Error::RowNotFound => "row not found",
            sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_) => "decode",
            sqlx::Error::PoolTimedOut => "pool timed out",
            sqlx::Error::PoolClosed => "pool closed",
            _ => "driver",
        };
        Self::Database(class.to_owned())
    }
}

/// Half-open `[from_ms, to_ms)` UTC interval in epoch milliseconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct Span {
    /// Inclusive start.
    pub from_ms: u64,
    /// Exclusive end.
    pub to_ms: u64,
}

impl Span {
    /// Builds the span from `from_ms` to `to_ms`.
    pub const fn new(from_ms: u64, to_ms: u64) -> Self {
        Self { from_ms, to_ms }
    }
}

/// Price basis that partitions cached history: the adjustment kind and the
/// normalization epoch it was computed under.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Basis {
    /// Corporate-action normalization of the bars.
    pub adjustment: PriceAdjustment,
    /// Normalization epoch in UTC milliseconds, or `None` for an unversioned basis.
    pub epoch_ms: Option<u64>,
}

impl Hash for Basis {
    /// Hashes the adjustment token and epoch into `state`.
    fn hash<H: Hasher>(&self, state: &mut H) {
        sql::adjustment_text(self.adjustment).hash(state);
        self.epoch_ms.hash(state);
    }
}

/// Identity of one cached candle series.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct SeriesKey {
    /// Canonical instrument.
    pub instrument: Instrument,
    /// Bar interval.
    pub timeframe: Timeframe,
    /// Source family that produced the bars, such as `binance`.
    pub provider: String,
    /// Price basis partition.
    pub basis: Basis,
}

/// Counts of how an upsert treated its candles.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UpsertOutcome {
    /// Bars stored for a new start time.
    pub inserted: u64,
    /// Open bars replaced by a newer observation or closed.
    pub updated: u64,
    /// Final bars replaced by a final bar with other values.
    pub revised: u64,
    /// Duplicate, stale or reopening observations left unstored.
    pub ignored: u64,
}

/// Persistent cache of candle history partitioned by series and price basis.
pub trait CandleRepository: Send + Sync {
    /// Merges `candles` into the `key` series and unites `covered` with its
    /// stored coverage, in one transaction.
    fn upsert<'a>(
        &'a self,
        key: &'a SeriesKey,
        candles: &'a [Candle],
        covered: &'a [Span],
    ) -> StoreFuture<'a, UpsertOutcome>;

    /// Returns the bars of `key` starting in `[from_ms, to_ms)`, ascending.
    fn range<'a>(
        &'a self,
        key: &'a SeriesKey,
        from_ms: u64,
        to_ms: u64,
    ) -> StoreFuture<'a, Vec<Candle>>;

    /// Returns the coverage of `key` clipped to `[from_ms, to_ms)`, minus the
    /// slots of stored open bars.
    fn coverage<'a>(
        &'a self,
        key: &'a SeriesKey,
        from_ms: u64,
        to_ms: u64,
    ) -> StoreFuture<'a, Vec<Span>>;

    /// Returns the newest stored bar of `key`, final or not.
    fn latest<'a>(&'a self, key: &'a SeriesKey) -> StoreFuture<'a, Option<Candle>>;

    /// Deletes the bars and coverage of `instrument` from `provider` that use
    /// the adjustment of `basis` under another epoch. Returns bars deleted.
    fn retain_basis<'a>(
        &'a self,
        instrument: &'a Instrument,
        provider: &'a str,
        basis: Basis,
    ) -> StoreFuture<'a, u64>;

    /// Deletes bars starting before `before_ms` and cuts coverage there.
    /// Returns bars deleted.
    fn prune(&self, before_ms: u64) -> StoreFuture<'_, u64>;
}

/// Cache of contract `Instrument` metadata per venue.
pub trait InstrumentCatalog: Send + Sync {
    /// Replaces every stored entry of `venue` with `entries` atomically.
    /// Returns the number of entries stored.
    fn replace_venue<'a>(
        &'a self,
        venue: Venue,
        entries: &'a [CatalogEntry],
    ) -> StoreFuture<'a, u64>;

    /// Inserts or replaces `entries` by instrument. Returns entries written.
    fn upsert_entries<'a>(&'a self, entries: &'a [CatalogEntry]) -> StoreFuture<'a, u64>;

    /// Lists entries, optionally only those of `venue` and `market_type`,
    /// ordered by instrument ID.
    fn list(
        &self,
        venue: Option<Venue>,
        market_type: Option<MarketType>,
    ) -> StoreFuture<'_, Vec<CatalogEntry>>;

    /// Returns the entry of `instrument`, if stored.
    fn entry<'a>(&'a self, instrument: &'a Instrument) -> StoreFuture<'a, Option<CatalogEntry>>;
}

/// Alert delivery outbox shared with the Python `SqlOutbox`.
pub trait AlertOutbox: Send + Sync {
    /// Adds `record` unless its idempotency key or delivery ID exists.
    /// Returns true when added.
    fn enqueue<'a>(&'a self, record: &'a DeliveryRecord) -> StoreFuture<'a, bool>;

    /// Claims up to `limit` pending deliveries due at `now_ms`, leasing each
    /// for `lease_ms`. Returns the records as read before the lease.
    fn due(&self, now_ms: u64, limit: u64, lease_ms: u64) -> StoreFuture<'_, Vec<DeliveryRecord>>;

    /// Claims like [`AlertOutbox::due`], but only deliveries on one of
    /// `channels`: a worker never claims a delivery it cannot send, so
    /// deliveries on other channels stay pending, untouched, for a service
    /// that can.
    fn due_on<'a>(
        &'a self,
        now_ms: u64,
        limit: u64,
        lease_ms: u64,
        channels: &'a [&'a str],
    ) -> StoreFuture<'a, Vec<DeliveryRecord>>;

    /// Marks `delivery_id` delivered at `now_ms` after `attempts` attempts.
    fn mark_delivered<'a>(
        &'a self,
        delivery_id: &'a str,
        now_ms: u64,
        attempts: u32,
    ) -> StoreFuture<'a, ()>;

    /// Records failed attempt number `attempts` of `delivery_id` with the
    /// redacted `error`, retrying at `next_attempt_ms` or dead-lettering
    /// when `dead` is true.
    fn mark_failed<'a>(
        &'a self,
        delivery_id: &'a str,
        attempts: u32,
        error: &'a str,
        next_attempt_ms: u64,
        dead: bool,
    ) -> StoreFuture<'a, ()>;

    /// Returns the delivery `delivery_id`, if stored.
    fn get<'a>(&'a self, delivery_id: &'a str) -> StoreFuture<'a, Option<DeliveryRecord>>;

    /// Lists up to `limit` dead deliveries, oldest first.
    fn dead_letters(&self, limit: u64) -> StoreFuture<'_, Vec<DeliveryRecord>>;
}

/// Signal history shared with the Python `SqlSignalRepository`.
pub trait SignalStore: Send + Sync {
    /// Stores `signal` once per tenant and dedupe key. Returns false for a
    /// duplicate dedupe key or signal ID.
    fn insert<'a>(&'a self, signal: &'a SignalRow) -> StoreFuture<'a, bool>;

    /// Returns signal `signal_id` when it belongs to `tenant_id`.
    fn signal<'a>(
        &'a self,
        tenant_id: &'a str,
        signal_id: &'a str,
    ) -> StoreFuture<'a, Option<SignalRow>>;

    /// Lists the signals of `tenant_id` matching `filter`, newest bar close
    /// first and then by ID.
    fn query<'a>(
        &'a self,
        tenant_id: &'a str,
        filter: &'a SignalFilter,
    ) -> StoreFuture<'a, Vec<SignalRow>>;
}

/// Python-compatible archive of recorded sparse one-minute bars.
pub trait SparseBarArchive: Send + Sync {
    /// Stores final `bars` of `instrument` from `provider` and unites
    /// `covered` with the stored coverage, atomically.
    fn put<'a>(
        &'a self,
        instrument: &'a Instrument,
        provider: &'a str,
        bars: &'a [SparseBar],
        covered: &'a [Span],
    ) -> StoreFuture<'a, ()>;

    /// Returns stored bars of `instrument` from `provider` starting in
    /// `[from_ms, to_ms)`, ascending.
    fn minutes<'a>(
        &'a self,
        instrument: &'a Instrument,
        provider: &'a str,
        from_ms: u64,
        to_ms: u64,
    ) -> StoreFuture<'a, Vec<SparseBar>>;

    /// Returns stored coverage of `instrument` from `provider` clipped to
    /// `[from_ms, to_ms)`.
    fn coverage<'a>(
        &'a self,
        instrument: &'a Instrument,
        provider: &'a str,
        from_ms: u64,
        to_ms: u64,
    ) -> StoreFuture<'a, Vec<Span>>;

    /// Deletes bars before `before_ms` and cuts coverage there. Returns bars
    /// deleted.
    fn prune(&self, before_ms: u64) -> StoreFuture<'_, u64>;
}
