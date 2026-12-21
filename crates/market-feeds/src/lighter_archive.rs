// SPDX-License-Identifier: MIT
//! Lighter public trade archive (AWS Public Blockchain Data, Parquet).
//!
//! Lighter's REST trade history reaches back only about 53 minutes. The AWS
//! Public Blockchain Data program publishes every Lighter mainnet trade as
//! one keyless Parquet file per UTC day (verified live 2026-11-23):
//!
//! * `s3://aws-public-blockchain/v1.1/lighter/core/mainnet/trades/
//!   date=YYYY-MM-DD/trades.parquet`, served anonymously and unsigned at
//!   `https://aws-public-blockchain.s3.amazonaws.com/...` with HTTP range
//!   support. Days start 2025-01-17; a day appears at about 07:00 UTC the
//!   next day (HTTP 404 before). The ETag is a multipart one, so no
//!   whole-file digest is published;
//! * one file holds every market: 1.6-3.8 M rows and 150-300 MB a day,
//!   ZSTD, row groups of 1 M rows, rows ordered by `(timestamp, id)`, 43
//!   columns. Only these are read: `id` (int64, the REST `trade_id`, unique
//!   and increasing), `timestamp` (int64 epoch milliseconds, the block time,
//!   as in REST; `transaction_time` is microseconds), `price` and `size`
//!   (int64 in units of the market's `supported_price_decimals` and
//!   `supported_size_decimals`; `usdc_amount` equals `price * size`),
//!   `is_maker_ask` and `trade_type` (`trade`, `liquidation`, `deleverage`,
//!   `market-settlement`);
//! * `is_maker_ask` true means the resting maker sold, so the aggressor
//!   bought, as in REST and WebSocket trades (5,696 of 5,711 multi-fill
//!   orders in one block and 4,870 of 4,871 moving sweeps in the taker's
//!   direction, on BTC 2026-11-21; the opposite reading gives 1,676 and 30
//!   of 55);
//! * `public_market_index` is the REST `market_id` (internal `market_id` 80
//!   is public 4099, DRV). It is null in files up to at least 2026-06, when
//!   `market_id` was the public id, so the key is
//!   `coalesce(public_market_index, market_id)`. Row groups whose statistics
//!   exclude the market are skipped, but rows are time ordered and every row
//!   group spans all markets, so the cheap market column is read first and
//!   the other columns only when it holds the market;
//! * Lighter's candles count only `trade` rows (liquidations are excluded
//!   from volume and prices: 40 of 40 sampled minutes), open at the previous
//!   close and include that open in high and low, and the `1d` candle's `i`
//!   is the id of the day's last trade.
//!
//! A day is accepted only when its `trade` rows reproduce Lighter's own
//! `1d` candle: close, last trade id, high and low (with the open), base
//! volume exactly and quote volume within the candle's float rounding. A
//! wrong market mapping, a missing row group or wrong decimals fail that
//! check and nothing is written.
//!
//! Only the footer and the needed column chunks are fetched, by HTTP range
//! requests pinned to the footer's ETag (`If-Match`), with bounded
//! concurrency; row groups are decoded one at a time and nothing is written
//! to disk. BTC on 2026-11-21 (211 MB, 2.24 M rows) costs about 19 MB.
//!
//! Deviations from the Python service (frozen Rust contracts):
//!
//! * [`DayArchive::import_day`] returns the folded day ([`DayImport`])
//!   instead of writing through a sink; the engine's recorder persists.
//!   Python's `FOLD_TRADES`/`SINK_BARS` batching has no counterpart here.
//! * Archive bars carry the venue's `.trades` source label: the [`Source`]
//!   contract accepts only `{origin}.{transport}` labels, so Python's
//!   `lighter.trades.archive` has no counterpart here.
//! * Nothing is cached on disk (as in Python): there is no `.part`+rename
//!   step and no cache directory, so `prune` only forgets not-yet-published
//!   markers. The markers are keyed by day, because one file holds every
//!   market (the per-symbol siblings key theirs per (symbol, day)).
//! * The retry and TTL clock is an injected [`Clock`] (Python injects
//!   `time.monotonic`); the archive host, REST base, concurrency,
//!   coalescing gap and timeout are constructor seams so tests can serve
//!   doubles (Python mocks them with respx).

use crate::{
    day_archive::{DayArchive, DayImport},
    http::{self, MAX_RESPONSE_BYTES},
    lighter::symbol,
    normalize::{exact_decimal, number_decimal},
};
use arrow::{
    array::{
        Array, ArrayRef, BooleanArray, Int64Array, LargeStringArray, StringArray, StringViewArray,
    },
    compute::cast,
    datatypes::DataType,
};
use bytes::Bytes;
use futures_util::future::{BoxFuture, join_all};
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use joseph_contracts::{Instrument, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError, Span,
    recorded::{archivable_seconds, volumes_agree},
    trades::{AggressorSide, Trade, TradeCoverage},
};
use parquet::{
    arrow::{
        ProjectionMask,
        arrow_reader::{ArrowReaderMetadata, ArrowReaderOptions, ParquetRecordBatchReaderBuilder},
    },
    errors::{ParquetError, Result as ParquetResult},
    file::{
        metadata::{ColumnChunkMetaData, ParquetMetaData, ParquetMetaDataReader, RowGroupMetaData},
        reader::{ChunkReader, Length},
        statistics::Statistics,
    },
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Number, Value};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Seek, SeekFrom},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

/// Public origin of the Lighter trade archive.
pub const BASE_URL: &str = "https://aws-public-blockchain.s3.amazonaws.com";
/// Lighter's REST base (market ids and `1d` candles).
pub const REST_URL: &str = "https://mainnet.zklighter.elliot.ai/api/v1";
/// Path template of a day's Parquet file.
const DAY_PATH: &str = "v1.1/lighter/core/mainnet/trades/date={day}/trades.parquet";
/// Source label of the archive's bars (Python: `lighter.trades.archive`,
/// which the frozen `Source` contract cannot express).
const SOURCE: Source = Source::new(Venue::Lighter, Transport::Trades);
/// One day in milliseconds.
pub const DAY_MS: u64 = 86_400_000;
/// Bytes of the first (tail) read: what the footer parse wants.
pub const TAIL_BYTES: u64 = 65_536;
/// Largest gap (bytes) between chunks fetched in one request.
const MAX_GAP: u64 = 65_536;
/// Milliseconds before an unpublished day is requested again.
const MISSING_RETRY_MS: u64 = 1_800_000;
/// Milliseconds the `orderBooks` market ids and decimals are reused.
const MARKETS_TTL_MS: u64 = 3_600_000;
/// Decimals of the quote asset (USDC), as in this crate's candles adapter.
const QUOTE_DECIMALS: u32 = 6;
/// The public market column of a row group.
pub const PUBLIC_KEY: &str = "public_market_index";
/// The internal market column of a row group.
pub const INTERNAL_KEY: &str = "market_id";
/// Columns read of the trade rows.
pub const TRADE_COLUMNS: [&str; 6] = [
    "timestamp",
    "id",
    "price",
    "size",
    "is_maker_ask",
    "trade_type",
];
/// The trade type Lighter's candles count.
pub const BOOK_TRADE: &str = "trade";
/// Last four bytes of every Parquet file.
const MAGIC: &[u8] = b"PAR1";
/// Capability note describing the archive.
const NOTE: &str = "Older seconds history is imported from the AWS Public Blockchain Data Lighter trade archive (s3://aws-public-blockchain, keyless; UTC days, published about seven hours after the day ends) by HTTP range reads of the needed columns. A day is used only when its trades fold exactly to Lighter's own 1d candle, which (like every Lighter candle) excludes liquidation fills.";
/// Generic client name sent to the archive host.
const USER_AGENT: &str = concat!("joseph-market-feeds/", env!("CARGO_PKG_VERSION"));

/// Wall-clock source used when no clock is injected.
struct SystemClock;

impl Clock for SystemClock {
    /// Returns the current UTC epoch time in milliseconds.
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

/// Returns the `[start, end)` of an archive (UTC) day.
///
/// Args:
///     day: UTC date.
///
/// Returns:
///     Epoch milliseconds; days outside the representable range clamp to
///     zero (the archive starts in 2025).
pub fn day_bounds(day: Date) -> Span {
    let start = day_start_ms(day);
    (start, start + DAY_MS)
}

/// Returns 00:00 UTC of `day` in epoch milliseconds.
///
/// Args:
///     day: UTC date.
///
/// Returns:
///     Epoch milliseconds; days outside the representable range clamp to
///     zero.
fn day_start_ms(day: Date) -> u64 {
    let Ok(zoned) = day.to_zoned(TimeZone::UTC) else {
        return 0;
    };
    u64::try_from(zoned.timestamp().as_millisecond()).unwrap_or(0)
}

/// Returns the archive (UTC) day containing a time.
///
/// Args:
///     ts_ms: Epoch milliseconds.
///
/// Returns:
///     UTC date; values outside the representable range clamp to their edge.
pub fn day_of(ts_ms: u64) -> Date {
    let Ok(ms) = i64::try_from(ts_ms) else {
        return Date::MAX;
    };
    Timestamp::from_millisecond(ms)
        .map(|time| time.to_zoned(TimeZone::UTC).date())
        .unwrap_or(Date::MAX)
}

/// Lighter market identity and integer scaling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Market {
    /// Public (REST) market id.
    pub market_id: i64,
    /// Decimals of the integer `price` column.
    pub price_decimals: u32,
    /// Decimals of the integer `size` column.
    pub size_decimals: u32,
}

impl Market {
    /// Scales an integer price.
    ///
    /// Args:
    ///     value: Archive integer.
    ///
    /// Returns:
    ///     Price.
    ///
    /// Returns Unavailable when the scaled value does not fit a decimal.
    pub fn price(&self, value: i64) -> Result<Decimal, MarketError> {
        scale(i128::from(value), self.price_decimals)
    }

    /// Scales an integer size.
    ///
    /// Args:
    ///     value: Archive integer (a day's sizes are summed i128-wide).
    ///
    /// Returns:
    ///     Base quantity.
    ///
    /// Returns Unavailable when the scaled value does not fit a decimal.
    pub fn size(&self, value: i128) -> Result<Decimal, MarketError> {
        scale(value, self.size_decimals)
    }

    /// Scales an integer `price * size` product.
    ///
    /// Args:
    ///     value: Product of archive integers (a day's products are summed
    ///     i128-wide).
    ///
    /// Returns:
    ///     Quote amount.
    ///
    /// Returns Unavailable when the scaled value does not fit a decimal.
    pub fn quote(&self, value: i128) -> Result<Decimal, MarketError> {
        scale(
            value,
            self.price_decimals.saturating_add(self.size_decimals),
        )
    }
}

/// Returns `value` scaled by `10^-places`, exactly (Python's
/// `Decimal(value).scaleb(-places)` under a 60-digit context).
fn scale(value: i128, places: u32) -> Result<Decimal, MarketError> {
    let sign = if value < 0 { "-" } else { "" };
    let digits = value.unsigned_abs().to_string();
    let places = places as usize;
    let text = if places == 0 {
        format!("{sign}{digits}")
    } else if digits.len() <= places {
        format!("{sign}0.{}{digits}", "0".repeat(places - digits.len()))
    } else {
        let split = digits.len() - places;
        format!("{sign}{}.{}", &digits[..split], &digits[split..])
    };
    Decimal::from_str_exact(&text).map_err(|_| MarketError::Unavailable)
}

/// Read-only view of the fetched byte ranges of a remote file.
///
/// The Parquet reader fetches the footer and column chunks through it.
/// Reads may span adjacent buffers; a read of bytes that were not fetched
/// fails (it means a range was computed wrongly).
pub struct SparseFile {
    size: u64,
    buffers: Arc<BTreeMap<u64, Vec<u8>>>,
    pos: u64,
}

impl SparseFile {
    /// Initializes the view.
    ///
    /// Args:
    ///     size: Size of the whole remote file.
    ///     buffers: Fetched bytes by file offset.
    pub fn new(size: u64, buffers: impl IntoIterator<Item = (u64, Vec<u8>)>) -> Self {
        Self {
            size,
            buffers: Arc::new(buffers.into_iter().collect()),
            pos: 0,
        }
    }

    /// Returns the view at `pos`, sharing the fetched buffers.
    fn at(&self, pos: u64) -> Self {
        Self {
            size: self.size,
            buffers: Arc::clone(&self.buffers),
            pos,
        }
    }

    /// Fills `buf` from the current offset, spanning adjacent buffers.
    ///
    /// Returns the number of bytes filled; fewer only at the end of the
    /// file. A wanted byte that was not fetched fails.
    fn fill(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let end = self.size.min(self.pos.saturating_add(buf.len() as u64));
        let mut filled = 0;
        let mut cursor = self.pos;
        while cursor < end {
            let Some((start, buffer)) = self.buffers.range(..=cursor).next_back() else {
                return Err(unfetched(cursor));
            };
            let buffered_end = start + buffer.len() as u64;
            if cursor >= buffered_end {
                return Err(unfetched(cursor));
            }
            let stop = end.min(buffered_end);
            let from = (cursor - start) as usize;
            let to = (stop - start) as usize;
            buf[filled..filled + (to - from)].copy_from_slice(&buffer[from..to]);
            filled += to - from;
            cursor = stop;
        }
        self.pos = cursor;
        Ok(filled)
    }
}

/// Returns the error of a read of a byte that was not fetched.
fn unfetched(cursor: u64) -> std::io::Error {
    std::io::Error::other(format!("byte {cursor} of the archive was not fetched"))
}

impl Read for SparseFile {
    /// Reads fetched bytes from the current offset.
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.fill(buf)
    }
}

impl Seek for SparseFile {
    /// Moves the current offset.
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        let origin = match position {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::Current(offset) => i128::from(self.pos) + i128::from(offset),
            SeekFrom::End(offset) => i128::from(self.size) + i128::from(offset),
        };
        if origin < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "negative offset",
            ));
        }
        self.pos = origin as u64;
        Ok(self.pos)
    }
}

impl Length for SparseFile {
    /// Returns the size of the whole remote file.
    fn len(&self) -> u64 {
        self.size
    }
}

impl ChunkReader for SparseFile {
    type T = SparseFile;

    /// Returns a reader positioned at `start`.
    fn get_read(&self, start: u64) -> ParquetResult<SparseFile> {
        Ok(self.at(start))
    }

    /// Returns `length` bytes from `start` in memory.
    fn get_bytes(&self, start: u64, length: usize) -> ParquetResult<Bytes> {
        let mut buffer = vec![0u8; length];
        let mut view = self.at(start);
        let filled = view
            .fill(&mut buffer)
            .map_err(|error| ParquetError::External(Box::new(error)))?;
        if filled != length {
            return Err(ParquetError::External(Box::new(std::io::Error::other(
                "short byte range",
            ))));
        }
        Ok(Bytes::from(buffer))
    }
}

/// Returns the byte range of a column chunk as the reader fetches it.
///
/// A dictionary page, when there is one, precedes the data pages.
///
/// Args:
///     column: The column chunk's metadata.
///
/// Returns:
///     `(start, end)` file offsets.
pub fn chunk_range(column: &ColumnChunkMetaData) -> (u64, u64) {
    let mut start = column.data_page_offset();
    if let Some(dictionary) = column.dictionary_page_offset()
        && dictionary > 0
        && dictionary < start
    {
        start = dictionary;
    }
    (start as u64, (start + column.compressed_size()) as u64)
}

/// Merges byte ranges that touch or lie close together.
///
/// Args:
///     ranges: `(start, end)` ranges in any order.
///     max_gap: Largest gap, in bytes, fetched to save a request.
///
/// Returns:
///     Ascending disjoint ranges.
pub fn coalesce(ranges: &[(u64, u64)], max_gap: u64) -> Vec<(u64, u64)> {
    let mut sorted = ranges.to_vec();
    sorted.sort();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (start, end) in sorted {
        if let Some(last) = out.last_mut()
            && start.saturating_sub(last.1) <= max_gap
        {
            last.1 = last.1.max(end);
            continue;
        }
        out.push((start, end));
    }
    out
}

/// Row-group statistics of one integer column (`None` = unknown).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stats {
    /// Minimum non-null value.
    low: Option<i64>,
    /// Maximum non-null value.
    high: Option<i64>,
    /// Null count.
    nulls: Option<u64>,
}

impl Stats {
    /// Checks whether a non-null value of the column may equal one.
    ///
    /// Args:
    ///     value: Value.
    ///
    /// Returns:
    ///     False only when the statistics exclude it.
    fn may_equal(&self, value: i64) -> bool {
        self.low
            .is_none_or(|low| self.high.is_none_or(|high| low <= value && value <= high))
    }
}

/// Reads the statistics of a column of a row group.
///
/// Args:
///     group: The row group's metadata.
///     names: Column names in file order.
///     name: Column.
///
/// Returns:
///     Statistics, or `None` when the file has no such column.
fn stats(group: &RowGroupMetaData, names: &[String], name: &str) -> Option<Stats> {
    let index = names.iter().position(|existing| existing == name)?;
    let Some(statistics) = group.column(index).statistics() else {
        return Some(Stats {
            low: None,
            high: None,
            nulls: None,
        });
    };
    let (low, high) = match statistics {
        Statistics::Int32(values) => (
            values.min_opt().map(|value| i64::from(*value)),
            values.max_opt().map(|value| i64::from(*value)),
        ),
        Statistics::Int64(values) => (values.min_opt().copied(), values.max_opt().copied()),
        _ => (None, None),
    };
    // Python reads min and max only when both are present.
    let (low, high) = match (low, high) {
        (Some(low), Some(high)) => (Some(low), Some(high)),
        _ => (None, None),
    };
    Some(Stats {
        low,
        high,
        nulls: statistics.null_count_opt(),
    })
}

/// Chooses the market columns of a row group from its statistics.
///
/// The market key is `coalesce(public_market_index, market_id)`.
///
/// Args:
///     group: The row group's metadata.
///     names: Column names in file order.
///     market_id: Public market id.
///
/// Returns:
///     Columns to read, or empty when the statistics prove that no row
///     belongs to the market.
///
/// Returns Unavailable when the file has no `market_id` column.
pub fn key_columns(
    group: &RowGroupMetaData,
    names: &[String],
    market_id: i64,
) -> Result<Vec<&'static str>, MarketError> {
    let Some(internal) = stats(group, names, INTERNAL_KEY) else {
        return Err(MarketError::Unavailable);
    };
    let Some(public) = stats(group, names, PUBLIC_KEY) else {
        return Ok(if internal.may_equal(market_id) {
            vec![INTERNAL_KEY]
        } else {
            vec![]
        });
    };
    let rows = group.num_rows();
    let has_values = public
        .nulls
        .is_none_or(|nulls| (nulls as i128) < i128::from(rows));
    let has_nulls = public.nulls.is_none_or(|nulls| nulls > 0);
    if !((has_values && public.may_equal(market_id))
        || (has_nulls && internal.may_equal(market_id)))
    {
        return Ok(vec![]);
    }
    if !has_nulls {
        return Ok(vec![PUBLIC_KEY]);
    }
    if !has_values {
        return Ok(vec![INTERNAL_KEY]);
    }
    Ok(vec![PUBLIC_KEY, INTERNAL_KEY])
}

/// One kept trade row of the archive (Python's `SCHEMA` columns).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArchiveRow {
    /// Venue time in UTC epoch milliseconds.
    pub timestamp: i64,
    /// Venue trade id.
    pub id: i64,
    /// Integer price in the market's price decimals.
    pub price: i64,
    /// Integer size in the market's size decimals.
    pub size: i64,
    /// True when the maker asked, so the aggressor bought.
    pub is_maker_ask: bool,
}

/// What a day's trades must reproduce (Lighter's `1d` candle).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayTotals {
    /// Candle open (the previous close) or the first trade's price.
    pub open: Decimal,
    /// Highest price.
    pub high: Decimal,
    /// Lowest price.
    pub low: Decimal,
    /// Last price.
    pub close: Decimal,
    /// Base volume.
    pub base_volume: Decimal,
    /// Quote volume.
    pub quote_volume: Decimal,
    /// Id of the last trade (`None` when not published).
    pub last_trade_id: Option<i64>,
}

/// Folds a day's trades into the totals a `1d` candle publishes.
///
/// The rows must be sorted by time and trade id: the open is the first
/// trade's price and the close the last's. Sizes and `price * size`
/// products are summed i128-wide, so a day cannot overflow.
///
/// Args:
///     rows: Archive rows of one day, sorted by time and id.
///     scale: Market (integer scaling).
///
/// Returns:
///     Exact totals, or `None` without trades.
///
/// Returns Unavailable when a sum overflows.
pub fn totals(rows: &[ArchiveRow], scale: &Market) -> Result<Option<DayTotals>, MarketError> {
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return Ok(None);
    };
    let mut high = first.price;
    let mut low = first.price;
    let mut base: i128 = 0;
    let mut quote: i128 = 0;
    for row in rows {
        high = high.max(row.price);
        low = low.min(row.price);
        base = base
            .checked_add(i128::from(row.size))
            .ok_or(MarketError::Unavailable)?;
        quote = quote
            .checked_add(i128::from(row.price) * i128::from(row.size))
            .ok_or(MarketError::Unavailable)?;
    }
    Ok(Some(DayTotals {
        open: scale.price(first.price)?,
        high: scale.price(high)?,
        low: scale.price(low)?,
        close: scale.price(last.price)?,
        base_volume: scale.size(base)?,
        quote_volume: scale.quote(quote)?,
        last_trade_id: Some(last.id),
    }))
}

/// Checks that a day's trades reproduce Lighter's `1d` candle.
///
/// The candle opens at the previous close and includes it in high and low,
/// so high and low are compared with the open folded in. Base volume and
/// prices must be equal, quote volume may differ by the candle's float
/// rounding ([`volumes_agree`]), and the last trade id must equal the
/// candle's `i` when published. A day without trades matches only a
/// missing or zero-volume candle.
///
/// Args:
///     found: Totals of the archived trades.
///     expected: The `1d` candle (`None` when the venue has none).
///
/// Returns:
///     True when they agree.
pub fn matches(found: Option<&DayTotals>, expected: Option<&DayTotals>) -> bool {
    let Some(found) = found else {
        return expected.is_none_or(|expected| expected.base_volume == Decimal::ZERO);
    };
    let Some(expected) = expected else {
        return false;
    };
    found.close == expected.close
        && found.high.max(expected.open) == expected.high
        && found.low.min(expected.open) == expected.low
        && found.base_volume == expected.base_volume
        && volumes_agree(found.quote_volume, expected.quote_volume)
        && expected
            .last_trade_id
            .is_none_or(|last| found.last_trade_id == Some(last))
}

/// Converts archive rows into trades (Python's `iter_trades`, in one list:
/// the frozen contract folds the whole day at once).
///
/// `is_maker_ask` true means the aggressor bought; integers scale by the
/// market's decimals.
///
/// Args:
///     rows: Archive rows of one day (sorted by time and id).
///     scale: Market (integer scaling).
///     received_ms: Receipt time stamped on the trades.
///
/// Returns:
///     Trades in row order.
///
/// Returns Unavailable when a timestamp does not fit epoch milliseconds or
/// a scaled value does not fit a decimal.
pub fn to_trades(
    rows: &[ArchiveRow],
    scale: &Market,
    received_ms: u64,
) -> Result<Vec<Trade>, MarketError> {
    let mut trades = Vec::with_capacity(rows.len());
    for row in rows {
        trades.push(Trade {
            trade_id: row.id.to_string(),
            ts_ms: u64::try_from(row.timestamp).map_err(|_| MarketError::Unavailable)?,
            received_at_ms: received_ms,
            price: scale.price(row.price)?,
            quantity: scale.size(i128::from(row.size))?,
            quote_quantity: None,
            side: if row.is_maker_ask {
                AggressorSide::Buy
            } else {
                AggressorSide::Sell
            },
            aggregated: false,
        });
    }
    Ok(trades)
}

/// Returns the leaf column index of `name` in the file's schema.
fn leaf_index(metadata: &ParquetMetaData, name: &str) -> Option<usize> {
    metadata
        .file_metadata()
        .schema_descr()
        .columns()
        .iter()
        .position(|column| column.name() == name)
}

/// Returns the column names of a file's schema, in file order.
fn column_names(metadata: &ParquetMetaData) -> Vec<String> {
    metadata
        .file_metadata()
        .schema_descr()
        .columns()
        .iter()
        .map(|column| column.name().to_owned())
        .collect()
}

/// Reads one integer column of a batch as i64 values (nulls kept).
fn int64_values(array: &ArrayRef) -> Result<Vec<Option<i64>>, MarketError> {
    let casted = cast(array.as_ref(), &DataType::Int64).map_err(|_| MarketError::Unavailable)?;
    let casted = casted
        .as_any()
        .downcast_ref::<Int64Array>()
        .ok_or(MarketError::Unavailable)?;
    Ok((0..casted.len())
        .map(|row| {
            if casted.is_null(row) {
                None
            } else {
                Some(casted.value(row))
            }
        })
        .collect())
}

/// Reads one boolean column of a batch (nulls kept).
fn boolean_values(array: &ArrayRef) -> Result<Vec<Option<bool>>, MarketError> {
    let array = array
        .as_any()
        .downcast_ref::<BooleanArray>()
        .ok_or(MarketError::Unavailable)?;
    Ok((0..array.len())
        .map(|row| {
            if array.is_null(row) {
                None
            } else {
                Some(array.value(row))
            }
        })
        .collect())
}

/// Reads one string column of a batch, marking the `trade` rows.
///
/// Nulls are false, as Python's `fill_null` does.
fn book_flags(array: &ArrayRef) -> Result<Vec<bool>, MarketError> {
    let invalid = || MarketError::Unavailable;
    match array.data_type() {
        DataType::Utf8 => {
            let array = array
                .as_any()
                .downcast_ref::<StringArray>()
                .ok_or_else(invalid)?;
            Ok((0..array.len())
                .map(|row| !array.is_null(row) && array.value(row) == BOOK_TRADE)
                .collect())
        }
        DataType::LargeUtf8 => {
            let array = array
                .as_any()
                .downcast_ref::<LargeStringArray>()
                .ok_or_else(invalid)?;
            Ok((0..array.len())
                .map(|row| !array.is_null(row) && array.value(row) == BOOK_TRADE)
                .collect())
        }
        DataType::Utf8View => {
            let array = array
                .as_any()
                .downcast_ref::<StringViewArray>()
                .ok_or_else(invalid)?;
            Ok((0..array.len())
                .map(|row| !array.is_null(row) && array.value(row) == BOOK_TRADE)
                .collect())
        }
        _ => Err(invalid()),
    }
}

/// Decodes the market columns of one row group into a market mask.
///
/// Runs on the blocking pool (Python's `asyncio.to_thread`).
fn decode_mask(
    size: u64,
    metadata: Arc<ParquetMetaData>,
    index: usize,
    keys: Vec<&'static str>,
    market_id: i64,
    buffers: Vec<(u64, Vec<u8>)>,
) -> Result<Vec<bool>, MarketError> {
    let invalid = || MarketError::Unavailable;
    let leaf_indices = keys
        .iter()
        .map(|key| leaf_index(&metadata, key).ok_or_else(invalid))
        .collect::<Result<Vec<_>, _>>()?;
    let file = SparseFile::new(size, buffers);
    let arrow = ArrowReaderMetadata::try_new(Arc::clone(&metadata), ArrowReaderOptions::default())
        .map_err(|_| invalid())?;
    let batches = ParquetRecordBatchReaderBuilder::new_with_metadata(file, arrow)
        .with_row_groups(vec![index])
        .with_projection(ProjectionMask::leaves(
            metadata.file_metadata().schema_descr(),
            leaf_indices,
        ))
        .build()
        .map_err(|_| invalid())?;
    let mut per_column: Vec<Vec<Option<i64>>> = (0..keys.len()).map(|_| Vec::new()).collect();
    let mut rows = 0;
    for batch in batches {
        let batch = batch.map_err(|_| invalid())?;
        rows += batch.num_rows();
        for (position, key) in keys.iter().enumerate() {
            let array = batch.column_by_name(key).ok_or_else(invalid)?;
            per_column[position].extend(int64_values(array)?);
        }
    }
    let mut mask = Vec::with_capacity(rows);
    for row in 0..rows {
        let mut key: Option<i64> = None;
        for column in &per_column {
            if let Some(value) = column.get(row).copied().flatten() {
                key = Some(value);
                break;
            }
        }
        mask.push(key == Some(market_id));
    }
    Ok(mask)
}

/// Decodes the trade columns of one row group and keeps the book trades.
///
/// Rows of another market, rows whose `trade_type` is not `trade` and rows
/// with a null field of the kept columns are rejected (Python checks the
/// nulls one step later, with the same outcome). Runs on the blocking pool.
fn decode_trades(
    size: u64,
    metadata: Arc<ParquetMetaData>,
    index: usize,
    mask: Vec<bool>,
    buffers: Vec<(u64, Vec<u8>)>,
) -> Result<Vec<ArchiveRow>, MarketError> {
    let invalid = || MarketError::Unavailable;
    let leaf_indices = TRADE_COLUMNS
        .iter()
        .map(|column| leaf_index(&metadata, column).ok_or_else(invalid))
        .collect::<Result<Vec<_>, _>>()?;
    let file = SparseFile::new(size, buffers);
    let arrow = ArrowReaderMetadata::try_new(Arc::clone(&metadata), ArrowReaderOptions::default())
        .map_err(|_| invalid())?;
    let batches = ParquetRecordBatchReaderBuilder::new_with_metadata(file, arrow)
        .with_row_groups(vec![index])
        .with_projection(ProjectionMask::leaves(
            metadata.file_metadata().schema_descr(),
            leaf_indices,
        ))
        .build()
        .map_err(|_| invalid())?;
    let mut rows = Vec::new();
    let mut offset = 0;
    for batch in batches {
        let batch = batch.map_err(|_| invalid())?;
        let column = |name: &str| batch.column_by_name(name).ok_or_else(invalid);
        let timestamps = int64_values(column("timestamp")?)?;
        let ids = int64_values(column("id")?)?;
        let prices = int64_values(column("price")?)?;
        let sizes = int64_values(column("size")?)?;
        let sides = boolean_values(column("is_maker_ask")?)?;
        let books = book_flags(column("trade_type")?)?;
        for row in 0..batch.num_rows() {
            if !*mask.get(offset + row).ok_or_else(invalid)? || !books[row] {
                continue;
            }
            rows.push(ArchiveRow {
                timestamp: timestamps[row].ok_or_else(invalid)?,
                id: ids[row].ok_or_else(invalid)?,
                price: prices[row].ok_or_else(invalid)?,
                size: sizes[row].ok_or_else(invalid)?,
                is_maker_ask: sides[row].ok_or_else(invalid)?,
            });
        }
        offset += batch.num_rows();
    }
    Ok(rows)
}

/// One partial-content reply of the archive.
struct RangeReply {
    body: Vec<u8>,
    first: u64,
    total: u64,
    etag: Option<String>,
}

/// Parses `Content-Range: bytes a-b/total`.
///
/// Args:
///     header: Header value.
///
/// Returns:
///     `(first byte, total size)`.
///
/// Returns Unavailable on a missing or malformed header.
fn content_range(header: Option<&str>) -> Result<(u64, u64), MarketError> {
    let invalid = || MarketError::Unavailable;
    let header = header.ok_or_else(invalid)?;
    let (_, rest) = header.split_once(' ').ok_or_else(invalid)?;
    let (span, total) = rest.split_once('/').ok_or_else(invalid)?;
    let (first, _) = span.split_once('-').ok_or_else(invalid)?;
    let first: u64 = first.trim().parse().map_err(|_| invalid())?;
    let total: u64 = total.trim().parse().map_err(|_| invalid())?;
    Ok((first, total))
}

/// A remote archive file whose footer is parsed.
pub struct Remote {
    /// File URL.
    pub url: String,
    /// File size in bytes.
    pub size: u64,
    /// ETag the column reads are pinned to.
    pub etag: Option<String>,
    /// Parsed Parquet metadata.
    pub metadata: Arc<ParquetMetaData>,
    /// Column names in file order.
    pub names: Vec<String>,
}

/// Tuning knobs of [`LighterArchive`]; the defaults mirror the Python service.
pub struct LighterArchiveSettings {
    /// Archive host; tests point it at a double.
    pub base_url: String,
    /// Lighter REST base (market ids and `1d` candles); tests point it at
    /// a double.
    pub rest_url: String,
    /// Concurrent range requests (at least 1).
    pub max_concurrency: usize,
    /// Days imported at the same time (at least 1; bounds memory).
    pub max_days: usize,
    /// Largest gap, in bytes, between column chunks fetched in one
    /// request.
    pub coalesce_gap: u64,
    /// Per-request timeout of the client built here.
    pub timeout: Duration,
    /// Clock of the retry and TTL windows (Python: `time.monotonic`).
    pub clock: Arc<dyn Clock>,
}

impl Default for LighterArchiveSettings {
    /// Uses the public archive host, Lighter's REST base, four range
    /// requests, one day at a time, a 64 KiB coalescing gap, a 120 s
    /// timeout and the wall clock.
    fn default() -> Self {
        Self {
            base_url: BASE_URL.to_owned(),
            rest_url: REST_URL.to_owned(),
            max_concurrency: 4,
            max_days: 1,
            coalesce_gap: MAX_GAP,
            timeout: Duration::from_secs(120),
            clock: Arc::new(SystemClock),
        }
    }
}

/// Downloads serialized per (symbol, day), so concurrent calls fetch once.
type DayLocks = Mutex<HashMap<(String, Date), Arc<AsyncMutex<()>>>>;

/// Reads, verifies and archives Lighter's daily trade files remotely.
pub struct LighterArchive {
    http: reqwest::Client,
    base: String,
    rest: String,
    ranges: Arc<Semaphore>,
    days: Arc<Semaphore>,
    gap: u64,
    markets: AsyncMutex<Option<(u64, HashMap<String, Market>)>>,
    missing: Mutex<HashMap<Date, u64>>,
    locks: DayLocks,
    clock: Arc<dyn Clock>,
    requests: AtomicU64,
    bytes_received: AtomicU64,
}

impl LighterArchive {
    /// Builds the reader with the default [`LighterArchiveSettings`].
    ///
    /// Returns Unavailable if the HTTP client cannot initialize.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Result<Self, MarketError> {
        Self::with_settings(LighterArchiveSettings::default())
    }

    /// Builds the reader with `settings`. Returns Unavailable if the HTTP
    /// client cannot initialize.
    ///
    /// Args:
    ///     settings: Tuning knobs; see [`LighterArchiveSettings`].
    pub fn with_settings(settings: LighterArchiveSettings) -> Result<Self, MarketError> {
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(settings.timeout)
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(USER_AGENT)
                .build()
                .map_err(|_| MarketError::Unavailable)?,
            base: settings.base_url.trim_end_matches('/').to_owned(),
            rest: settings.rest_url.trim_end_matches('/').to_owned(),
            ranges: Arc::new(Semaphore::new(settings.max_concurrency.max(1))),
            days: Arc::new(Semaphore::new(settings.max_days.max(1))),
            gap: settings.coalesce_gap,
            markets: AsyncMutex::new(None),
            missing: Mutex::new(HashMap::new()),
            locks: Mutex::new(HashMap::new()),
            clock: settings.clock,
            requests: AtomicU64::new(0),
            bytes_received: AtomicU64::new(0),
        })
    }

    /// Returns the number of range requests answered with partial content.
    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::SeqCst)
    }

    /// Returns the body bytes of the partial responses received.
    pub fn bytes_received(&self) -> u64 {
        self.bytes_received.load(Ordering::SeqCst)
    }

    /// Returns the URL of a day's file.
    ///
    /// Args:
    ///     day: UTC date.
    ///
    /// Returns:
    ///     URL.
    pub fn url(&self, day: Date) -> String {
        let path = DAY_PATH.replace("{day}", &day.to_string());
        format!("{}/{}", self.base, path)
    }

    /// Resolves an instrument to its public market id and decimals.
    ///
    /// The `orderBooks` listing is cached for an hour. Python's parse
    /// builds an instrument per perpetual before the archive reads its
    /// metadata, so a perpetual missing `symbol`, `market_id`, the decimal
    /// counts or `min_base_amount` fails the whole listing; the same
    /// failure surface is kept here. Spot books are skipped.
    ///
    /// Args:
    ///     instrument: Lighter instrument.
    ///
    /// Returns:
    ///     Market.
    ///
    /// Returns NotFound when Lighter lists no such perpetual, RateLimited
    /// on a throttled listing and Unavailable when `orderBooks` is
    /// unreadable.
    pub async fn market(&self, instrument: &Instrument) -> Result<Market, MarketError> {
        let symbol = symbol(instrument)?;
        let mut markets = self.markets.lock().await;
        let now = self.clock.now_ms();
        let stale = markets
            .as_ref()
            .is_none_or(|(loaded_ms, _)| now.saturating_sub(*loaded_ms) > MARKETS_TTL_MS);
        if stale {
            let url = format!("{}/orderBooks", self.rest);
            let payload: OrderBooks =
                http::fetch_json(self.http.get(url), MAX_RESPONSE_BYTES).await?;
            let mut listed = HashMap::new();
            for book in &payload.order_books {
                if book.get("market_type").and_then(Value::as_str) != Some("perp") {
                    continue;
                }
                let book_symbol = book
                    .get("symbol")
                    .and_then(Value::as_str)
                    .ok_or(MarketError::Unavailable)?;
                let market_id = book
                    .get("market_id")
                    .and_then(Value::as_i64)
                    .ok_or(MarketError::Unavailable)?;
                let price_decimals = decimals(book, "supported_price_decimals")?;
                let size_decimals = decimals(book, "supported_size_decimals")?;
                decimal_field(
                    book.get("min_base_amount")
                        .ok_or(MarketError::Unavailable)?,
                )?;
                listed.insert(
                    book_symbol.to_owned(),
                    Market {
                        market_id,
                        price_decimals,
                        size_decimals,
                    },
                );
            }
            *markets = Some((now, listed));
        }
        let (_, listed) = markets
            .as_ref()
            .expect("the listing was just loaded or is cached");
        listed
            .get(symbol)
            .copied()
            .ok_or(MarketError::NotFound("lighter lists no market"))
    }

    /// Fetches Lighter's `1d` candle of a day.
    ///
    /// Python passes the instrument to `parse_candle` only for the candle's
    /// identity, which the totals drop, so it is not taken here.
    ///
    /// Args:
    ///     scale: Market.
    ///     day: UTC date.
    ///
    /// Returns:
    ///     Candle totals, or `None` when the venue has no candle that day.
    ///
    /// Returns RateLimited on a throttled reply and Unavailable when the
    /// candle cannot be read.
    pub async fn expected_totals(
        &self,
        scale: &Market,
        day: Date,
    ) -> Result<Option<DayTotals>, MarketError> {
        let (start, end) = day_bounds(day);
        let url = format!("{}/candles", self.rest);
        let payload: CandlePayload = http::fetch_json(
            self.http.get(url).query(&[
                ("market_id", scale.market_id.to_string()),
                ("resolution", "1d".to_owned()),
                ("start_timestamp", start.to_string()),
                ("end_timestamp", end.to_string()),
                ("count_back", "1".to_owned()),
            ]),
            MAX_RESPONSE_BYTES,
        )
        .await?;
        let zero = Number::from(0i64);
        for row in payload.c.into_iter().flatten() {
            if row.t != start {
                continue;
            }
            return Ok(Some(DayTotals {
                open: quantized(&row.o, scale.price_decimals)?,
                high: quantized(&row.h, scale.price_decimals)?,
                low: quantized(&row.l, scale.price_decimals)?,
                close: quantized(&row.c, scale.price_decimals)?,
                base_volume: quantized(row.v.as_ref().unwrap_or(&zero), scale.size_decimals)?,
                quote_volume: quantized(row.quote.as_ref().unwrap_or(&zero), QUOTE_DECIMALS)?,
                last_trade_id: row.last_trade_id,
            }));
        }
        Ok(None)
    }

    /// Reads the footer of a day's file.
    ///
    /// Args:
    ///     day: UTC date.
    ///
    /// Returns:
    ///     Parsed file, or `None` when the day is not published.
    ///
    /// Returns Unavailable on transport failures or a file that is not the
    /// expected Parquet.
    pub async fn open_file(&self, day: Date) -> Result<Option<Remote>, MarketError> {
        let url = self.url(day);
        let got = self
            .range_get(&url, &format!("-{TAIL_BYTES}"), None)
            .await?;
        let Some(RangeReply {
            body: tail,
            first,
            total: size,
            etag,
        }) = got
        else {
            return Ok(None);
        };
        // A Parquet file ends with the footer length (4 bytes, little
        // endian) and the magic; it also starts with the magic.
        if tail.len() < 12 || &tail[tail.len() - 4..] != MAGIC || first + tail.len() as u64 != size
        {
            return Err(MarketError::Unavailable);
        }
        let footer = match <[u8; 4]>::try_from(&tail[tail.len() - 8..tail.len() - 4]) {
            Ok(bytes) => u32::from_le_bytes(bytes) as u64,
            Err(_) => return Err(MarketError::Unavailable),
        };
        let begin = (size as i128) - 8 - (footer as i128);
        if begin < 4 {
            return Err(MarketError::Unavailable);
        }
        let begin = begin as u64;
        let mut buffers = vec![(first, tail)];
        if begin < first {
            // A footer longer than the tail read needs a second range.
            buffers.push((begin, self.span(&url, begin, first, etag.as_deref()).await?));
        }
        let parsed = match tokio::task::spawn_blocking(move || -> Result<Remote, MarketError> {
            let invalid = || MarketError::Unavailable;
            let file = SparseFile::new(size, buffers);
            let mut reader = ParquetMetaDataReader::new();
            reader.try_parse(&file).map_err(|_| invalid())?;
            let metadata = Arc::new(reader.finish().map_err(|_| invalid())?);
            let names = column_names(&metadata);
            if TRADE_COLUMNS
                .iter()
                .any(|column| !names.iter().any(|name| name == column))
            {
                return Err(invalid());
            }
            Ok(Remote {
                url,
                size,
                etag,
                metadata,
                names,
            })
        })
        .await
        {
            Ok(Ok(remote)) => remote,
            Ok(Err(_)) | Err(_) => return Err(MarketError::Unavailable),
        };
        Ok(Some(parsed))
    }

    /// Reads one market's book trades of a day, row group by row group.
    ///
    /// Args:
    ///     day: UTC date.
    ///     scale: Market.
    ///
    /// Returns:
    ///     Rows sorted by time and trade id, or `None` when the day is not
    ///     published.
    ///
    /// Returns Unavailable on transport, format or decode failures.
    pub async fn read_day(
        &self,
        day: Date,
        scale: &Market,
    ) -> Result<Option<Vec<ArchiveRow>>, MarketError> {
        let Some(remote) = self.open_file(day).await? else {
            return Ok(None);
        };
        let mut rows = Vec::new();
        for index in 0..remote.metadata.num_row_groups() {
            if let Some(part) = self.row_group(&remote, index, scale.market_id).await? {
                rows.extend(part);
            }
        }
        rows.sort_by_key(|row| (row.timestamp, row.id));
        Ok(Some(rows))
    }

    /// Reads one market's book trades of one row group.
    ///
    /// The market columns are read first; the trade columns only when they
    /// hold the market.
    async fn row_group(
        &self,
        remote: &Remote,
        index: usize,
        market_id: i64,
    ) -> Result<Option<Vec<ArchiveRow>>, MarketError> {
        let group = remote.metadata.row_group(index);
        let keys = key_columns(group, &remote.names, market_id)?;
        if keys.is_empty() {
            return Ok(None);
        }
        let ranges = Self::column_ranges(remote, group, &keys);
        let buffers = self.fetch(remote, ranges).await?;
        let size = remote.size;
        let mask = match tokio::task::spawn_blocking({
            let metadata = Arc::clone(&remote.metadata);
            move || decode_mask(size, metadata, index, keys, market_id, buffers)
        })
        .await
        {
            Ok(Ok(mask)) => mask,
            Ok(Err(_)) | Err(_) => return Err(MarketError::Unavailable),
        };
        // Frees the market chunks before the trade columns are fetched.
        if !mask.iter().any(|kept| *kept) {
            return Ok(None);
        }
        let ranges = Self::column_ranges(remote, group, &TRADE_COLUMNS);
        let buffers = self.fetch(remote, ranges).await?;
        let rows = match tokio::task::spawn_blocking({
            let metadata = Arc::clone(&remote.metadata);
            move || decode_trades(size, metadata, index, mask, buffers)
        })
        .await
        {
            Ok(Ok(rows)) => rows,
            Ok(Err(_)) | Err(_) => return Err(MarketError::Unavailable),
        };
        Ok(Some(rows))
    }

    /// Returns the chunk ranges of `columns` of one row group.
    fn column_ranges(
        remote: &Remote,
        group: &RowGroupMetaData,
        columns: &[&str],
    ) -> Vec<(u64, u64)> {
        columns
            .iter()
            .filter_map(|name| {
                remote
                    .names
                    .iter()
                    .position(|existing| existing == name)
                    .map(|index| chunk_range(group.column(index)))
            })
            .collect()
    }

    /// Fetches byte ranges (coalesced, concurrently but bounded).
    ///
    /// Args:
    ///     remote: File.
    ///     ranges: `(start, end)` ranges.
    ///
    /// Returns:
    ///     Bytes by offset, ascending.
    ///
    /// Returns Unavailable: the first failure in range order, once every
    /// request has finished.
    async fn fetch(
        &self,
        remote: &Remote,
        ranges: Vec<(u64, u64)>,
    ) -> Result<Vec<(u64, Vec<u8>)>, MarketError> {
        let spans = coalesce(&ranges, self.gap);
        let mut requests = Vec::with_capacity(spans.len());
        for (start, end) in &spans {
            requests.push(self.span(&remote.url, *start, *end, remote.etag.as_deref()));
        }
        // Collecting failures lets every request finish before one is
        // raised, so no request is left running.
        let bodies = join_all(requests).await;
        let mut out = Vec::with_capacity(spans.len());
        for ((start, _), body) in spans.iter().zip(bodies) {
            out.push((*start, body?));
        }
        Ok(out)
    }

    /// Fetches the bytes `[start, end)` of a file.
    ///
    /// Args:
    ///     url: File URL.
    ///     start: First byte.
    ///     end: Exclusive end.
    ///     etag: ETag the file must still have.
    ///
    /// Returns:
    ///     Exactly `end - start` bytes.
    ///
    /// Returns Unavailable on failures or a short range.
    async fn span(
        &self,
        url: &str,
        start: u64,
        end: u64,
        etag: Option<&str>,
    ) -> Result<Vec<u8>, MarketError> {
        if end <= start {
            return Err(MarketError::Unavailable);
        }
        let got = self
            .range_get(url, &format!("{start}-{}", end - 1), etag)
            .await?;
        match got {
            Some(reply) if reply.first == start && reply.body.len() as u64 == end - start => {
                Ok(reply.body)
            }
            _ => Err(MarketError::Unavailable),
        }
    }

    /// Performs one range request.
    ///
    /// Args:
    ///     url: File URL.
    ///     span: Range value after `bytes=` (`a-b` or `-n`).
    ///     etag: ETag the file must still have.
    ///
    /// Returns:
    ///     The reply, or `None` when the file does not exist (only asked
    ///     without `etag`).
    ///
    /// Returns Unavailable on transport errors, a changed file or a
    /// response that is not a partial one.
    async fn range_get(
        &self,
        url: &str,
        span: &str,
        etag: Option<&str>,
    ) -> Result<Option<RangeReply>, MarketError> {
        let _permit = self
            .ranges
            .acquire()
            .await
            .map_err(|_| MarketError::Unavailable)?;
        let mut request = self
            .http
            .get(url)
            .header(reqwest::header::RANGE, format!("bytes={span}"));
        if let Some(etag) = etag {
            request = request.header(reqwest::header::IF_MATCH, etag);
        }
        let mut response = request.send().await.map_err(|_| MarketError::Unavailable)?;
        let status = response.status().as_u16();
        // S3 answers 403, not 404, for a missing key to a caller that may
        // not list the bucket.
        if etag.is_none() && matches!(status, 403 | 404) {
            return Ok(None);
        }
        // 412 means the file changed while being read.
        if status != 206 {
            return Err(MarketError::Unavailable);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| MarketError::Unavailable)?
        {
            body.extend_from_slice(&chunk);
        }
        self.requests.fetch_add(1, Ordering::SeqCst);
        self.bytes_received
            .fetch_add(body.len() as u64, Ordering::SeqCst);
        let (first, total) = content_range(
            response
                .headers()
                .get("content-range")
                .and_then(|value| value.to_str().ok()),
        )?;
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        Ok(Some(RangeReply {
            body,
            first,
            total,
            etag,
        }))
    }

    /// Returns the per-(symbol, day) import lock, creating it on first
    /// use, so concurrent calls for one day fetch in turn.
    fn day_lock(&self, symbol: &str, day: Date) -> Arc<AsyncMutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        locks.entry((symbol.to_owned(), day)).or_default().clone()
    }

    /// Remembers a day the venue has not published, for the retry window.
    fn remember_missing(&self, day: Date) {
        let now = self.clock.now_ms();
        self.missing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(day, now);
    }

    /// Forgets a missing-day marker after a successful read.
    fn forget_missing(&self, day: Date) {
        self.missing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&day);
    }
}

/// Returns one decimal count of an order book, which Lighter sends as an
/// integer.
fn decimals(book: &Value, name: &str) -> Result<u32, MarketError> {
    let value = book
        .get(name)
        .and_then(Value::as_i64)
        .ok_or(MarketError::Unavailable)?;
    u32::try_from(value).map_err(|_| MarketError::Unavailable)
}

/// Validates one decimal field of an order book, as Python's `base.dec`
/// does (the value itself is not used).
fn decimal_field(value: &Value) -> Result<(), MarketError> {
    match value {
        Value::Number(number) => number_decimal(number).map(|_| ()),
        Value::String(text) => exact_decimal(text.trim()).map(|_| ()),
        _ => Err(MarketError::Unavailable),
    }
}

/// `orderBooks` response.
#[derive(Deserialize)]
struct OrderBooks {
    /// Every listed order book.
    #[serde(default)]
    order_books: Vec<Value>,
}

/// `candles` response.
#[derive(Deserialize)]
struct CandlePayload {
    /// Rows; Lighter may omit the list when no bar exists.
    c: Option<Vec<CandleRow>>,
}

/// One `candles` row. Lighter omits zero values, so volumes default to
/// zero, as this crate's candles adapter treats them.
#[derive(Deserialize)]
struct CandleRow {
    /// Inclusive start in UTC milliseconds.
    t: u64,
    /// Opening price.
    o: Number,
    /// Highest price.
    h: Number,
    /// Lowest price.
    l: Number,
    /// Closing price.
    c: Number,
    /// Base volume.
    v: Option<Number>,
    /// Quote volume in USDC.
    #[serde(rename = "V")]
    quote: Option<Number>,
    /// Id of the day's last trade, when published.
    #[serde(rename = "i")]
    last_trade_id: Option<i64>,
}

/// Parses `raw` exactly and rounds it half-to-even to `places` decimals,
/// removing the binary floating-point residue of Lighter's doubles.
fn quantized(raw: &Number, places: u32) -> Result<Decimal, MarketError> {
    Ok(number_decimal(raw)?.round_dp(places).normalize())
}

/// Verifies a day against its candle, then folds it (Python's
/// `_import_table`).
///
/// Checks every kept row against the day's bounds and the totals against
/// the `1d` candle, then folds the trades into archivable 1s aggregates.
///
/// Args:
///     rows: Archive rows of one day, sorted by time and id.
///     instrument: Instrument.
///     scale: Market.
///     day: UTC date.
///     received_ms: Receipt time.
///     expected: The `1d` candle.
///
/// Returns:
///     The imported day.
///
/// Returns Unavailable on a trade outside the day or totals that do not
/// reproduce the candle (nothing is written then).
fn import_table(
    rows: &[ArchiveRow],
    instrument: &Instrument,
    scale: &Market,
    day: Date,
    received_ms: u64,
    expected: Option<&DayTotals>,
) -> Result<DayImport, MarketError> {
    let (start, end) = day_bounds(day);
    if rows.iter().any(|row| {
        i128::from(row.timestamp) < i128::from(start)
            || i128::from(row.timestamp) >= i128::from(end)
    }) {
        return Err(MarketError::Unavailable);
    }
    let found = totals(rows, scale)?;
    if !matches(found.as_ref(), expected) {
        return Err(MarketError::Unavailable);
    }
    let trades = to_trades(rows, scale, received_ms)?;
    let coverage = TradeCoverage {
        trades,
        from_ms: start,
        to_ms: end,
    };
    let (seconds, window) = archivable_seconds(&coverage, instrument, SOURCE, received_ms);
    Ok(DayImport {
        seconds,
        coverage: window,
        imported: true,
    })
}

impl DayArchive for LighterArchive {
    /// Returns the venue whose trades the archive holds.
    fn venue(&self) -> Venue {
        Venue::Lighter
    }

    /// Returns the capability note describing the archive.
    fn note(&self) -> &'static str {
        NOTE
    }

    /// Returns the archive (UTC) day containing a time.
    fn day_of(&self, ts_ms: u64) -> Date {
        day_of(ts_ms)
    }

    /// Returns the `[start, end)` of an archive (UTC) day.
    fn day_bounds(&self, day: Date) -> Span {
        day_bounds(day)
    }

    /// Archives one verified day of an instrument's trades.
    ///
    /// The day's rows are read and decoded on the blocking pool, verified
    /// against Lighter's `1d` candle and checked against the day's bounds,
    /// then folded into archivable 1s aggregates. A day found unpublished
    /// is not requested again for 30 minutes; `imported` is false then.
    fn import_day(
        &self,
        instrument: &Instrument,
        day: Date,
        received_ms: u64,
    ) -> BoxFuture<'_, Result<DayImport, MarketError>> {
        let instrument = instrument.clone();
        Box::pin(async move {
            let symbol = symbol(&instrument)?.to_owned();
            let missed = self
                .missing
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&day)
                .copied();
            if let Some(missed) = missed
                && self.clock.now_ms().saturating_sub(missed) < MISSING_RETRY_MS
            {
                return Ok(DayImport {
                    seconds: Vec::new(),
                    coverage: None,
                    imported: false,
                });
            }
            let _permit = self
                .days
                .acquire()
                .await
                .map_err(|_| MarketError::Unavailable)?;
            let lock = self.day_lock(&symbol, day);
            let _guard = lock.lock().await;
            let scale = self.market(&instrument).await?;
            let Some(rows) = self.read_day(day, &scale).await? else {
                self.remember_missing(day);
                return Ok(DayImport {
                    seconds: Vec::new(),
                    coverage: None,
                    imported: false,
                });
            };
            self.forget_missing(day);
            drop(_guard);
            let expected = self.expected_totals(&scale, day).await?;
            let parsed = tokio::task::spawn_blocking(move || -> Result<DayImport, MarketError> {
                import_table(
                    &rows,
                    &instrument,
                    &scale,
                    day,
                    received_ms,
                    expected.as_ref(),
                )
            })
            .await;
            match parsed {
                Ok(Ok(imported)) => Ok(imported),
                Ok(Err(_)) | Err(_) => Err(MarketError::Unavailable),
            }
        })
    }

    /// Forgets not-yet-published markers of days before a cut-off and
    /// returns the number of markers forgotten. Nothing is cached on disk.
    fn prune(&self, before_ms: u64) -> BoxFuture<'_, usize> {
        Box::pin(async move {
            let mut missing = self.missing.lock().unwrap_or_else(PoisonError::into_inner);
            let stale: Vec<Date> = missing
                .iter()
                .filter(|(day, _)| day_bounds(**day).1 <= before_ms)
                .map(|(day, _)| *day)
                .collect();
            for day in &stale {
                missing.remove(day);
            }
            stale.len()
        })
    }

    /// Releases the network resources of the archive. The reqwest client
    /// releases its connection pool when dropped, so there is nothing to
    /// close explicitly (Python closes an owned client).
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow::{
        array::{BooleanArray, Int16Array, StringArray},
        datatypes::{Field, Fields, Schema},
        record_batch::RecordBatch,
    };
    use axum::{
        Router,
        body::Body,
        http::{HeaderMap, StatusCode, Uri},
        response::{IntoResponse, Response},
    };
    use parquet::{
        arrow::arrow_writer::ArrowWriter,
        basic::Compression,
        file::{
            metadata::ParquetMetaData,
            properties::{EnabledStatistics, WriterProperties},
        },
    };
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// 2026-11-21, the captured day.
    const START: u64 = 1_795_219_200_000;
    /// The day's exclusive end.
    const END: u64 = START + DAY_MS;
    /// The ETag the double serves.
    const ETAG: &str = "\"etag-1\"";

    /// `(id, ms into the day, market_id, public index, price, size,
    /// is_maker_ask, trade_type)` — Python's `Row`.
    type Row = (
        i64,
        i64,
        i16,
        Option<i64>,
        i64,
        i64,
        Option<bool>,
        &'static str,
    );

    /// Rows of markets other than the one under test.
    const OTHERS: [Row; 2] = [
        (1, 100, 5, Some(5), 100, 1, Some(true), "trade"),
        (2, 200, 6, Some(6), 100, 1, Some(false), "trade"),
    ];

    /// Rows of the market under test plus its neighbours.
    const MIXED: [Row; 8] = [
        (10, 1_000, 1, Some(1), 600_000, 100, Some(true), "trade"),
        (11, 1_500, 1, Some(1), 600_010, 200, Some(false), "trade"),
        (
            12,
            1_500,
            1,
            Some(1),
            590_000,
            1_000,
            Some(false),
            "liquidation",
        ),
        (13, 5_000, 1, Some(1), 600_000, 7, Some(true), "deleverage"),
        (14, 7_200, 1, None, 600_020, 300, Some(true), "trade"),
        (15, 8_000, 80, Some(4099), 33_000, 40, Some(true), "trade"),
        (16, 8_000, 1, Some(4099), 33_000, 40, Some(false), "trade"),
        (
            17,
            86_399_000,
            1,
            Some(1),
            600_005,
            50,
            Some(false),
            "trade",
        ),
    ];

    /// Rows of markets late in the day.
    const QUIET: [Row; 2] = [
        (20, 86_399_500, 0, Some(0), 30_000, 1, Some(true), "trade"),
        (21, 86_399_600, 2, Some(2), 30_000, 1, Some(true), "trade"),
    ];

    /// The `1d` candle of the captured day.
    fn candle() -> Value {
        json!({
            "t": START, "o": 59999.0, "h": 60002.0, "l": 59999.0,
            "c": 60000.5, "v": 0.0065, "V": 390.00825, "i": 17,
        })
    }

    /// The `orderBooks` listing of the tests.
    fn books() -> Value {
        json!({
            "code": 200,
            "order_books": [
                {"symbol": "BTC", "market_id": 1, "market_type": "perp",
                 "supported_size_decimals": 5, "supported_price_decimals": 1,
                 "min_base_amount": "0.1", "status": "active"},
                {"symbol": "DRV", "market_id": 4099, "market_type": "perp",
                 "supported_size_decimals": 1, "supported_price_decimals": 5,
                 "min_base_amount": "0.1", "status": "active"},
                {"symbol": "QUIET", "market_id": 9, "market_type": "perp",
                 "supported_size_decimals": 2, "supported_price_decimals": 2,
                 "min_base_amount": "0.1", "status": "active"},
            ],
        })
    }

    /// 2026-11-21.
    fn day() -> Date {
        "2026-11-21".parse().unwrap()
    }

    /// Returns `day` minus `count` days.
    fn minus_days(day: Date, count: i64) -> Date {
        day.checked_sub(jiff::Span::new().days(count)).unwrap()
    }

    /// The BTC instrument of the tests.
    fn btc() -> Instrument {
        "lighter:perp:BTC".parse().unwrap()
    }

    /// The DRV instrument of the tests.
    fn drv() -> Instrument {
        "lighter:perp:DRV".parse().unwrap()
    }

    /// The QUIET instrument of the tests.
    fn quiet() -> Instrument {
        "lighter:perp:QUIET".parse().unwrap()
    }

    /// An instrument Lighter does not list.
    fn nope() -> Instrument {
        "lighter:perp:NOPE".parse().unwrap()
    }

    /// Builds a market by identity and decimals.
    fn market(market_id: i64, price_decimals: u32, size_decimals: u32) -> Market {
        Market {
            market_id,
            price_decimals,
            size_decimals,
        }
    }

    /// Parses a decimal exactly.
    fn dec(value: &str) -> Decimal {
        Decimal::from_str_exact(value).unwrap()
    }

    /// Fixed test clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the fixed scenario time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Mutable state of the archive double.
    #[derive(Default)]
    struct DoubleState {
        /// File bytes served.
        data: Vec<u8>,
        /// Current ETag.
        etag: String,
        /// Served `(start, end)` ranges in request order.
        ranges: Vec<(u64, u64)>,
        /// `If-Match` header of each file request.
        if_match: Vec<Option<String>>,
        /// Report a new ETag after every file reply.
        rotate_etag: bool,
        /// Serve file ranges after the first one byte short.
        short_ranges: bool,
        /// Serve the file with this reply instead.
        reply: Option<(u16, Vec<u8>, Option<String>)>,
        /// Serve the file as missing (HTTP 404).
        missing: bool,
        file_calls: usize,
        books_calls: usize,
        candles_calls: usize,
        /// `orderBooks` reply.
        books: Value,
        /// `candles` reply.
        candles: Value,
    }

    /// Builds the double's state serving `data`.
    fn state(data: Vec<u8>) -> DoubleState {
        DoubleState {
            data,
            etag: ETAG.to_owned(),
            books: books(),
            candles: json!({"code": 200, "r": "1d", "c": [candle()]}),
            ..DoubleState::default()
        }
    }

    /// Serves one request: the day file with range semantics, the market
    /// list or the `1d` candle.
    async fn serve_archive(
        double: Arc<Mutex<DoubleState>>,
        uri: Uri,
        headers: HeaderMap,
    ) -> Response {
        let path = uri.path().to_string();
        if path.ends_with("/orderBooks") {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.books_calls += 1;
            let books = state.books.clone();
            return axum::Json(books).into_response();
        }
        if path.ends_with("/candles") {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.candles_calls += 1;
            let candles = state.candles.clone();
            return axum::Json(candles).into_response();
        }
        let (data, etag, reply, missing, rotate, short) = {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.file_calls += 1;
            (
                state.data.clone(),
                state.etag.clone(),
                state.reply.clone(),
                state.missing,
                state.rotate_etag,
                state.short_ranges,
            )
        };
        if let Some((status, body, content_range)) = reply {
            let mut builder = Response::builder().status(StatusCode::from_u16(status).unwrap());
            if let Some(content_range) = content_range {
                builder = builder.header("content-range", content_range);
            }
            return builder.body(Body::from(body)).unwrap();
        }
        if missing {
            return StatusCode::NOT_FOUND.into_response();
        }
        let pinned = headers
            .get("if-match")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.if_match.push(pinned.clone());
            if pinned.is_some_and(|pinned| pinned != etag) {
                return StatusCode::PRECONDITION_FAILED.into_response();
            }
        }
        let spec = headers
            .get("range")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let spec = spec.strip_prefix("bytes=").unwrap_or_default();
        let size = data.len() as u64;
        let (start, end) = if let Some(suffix) = spec.strip_prefix('-') {
            let wanted: u64 = suffix.parse().unwrap_or(size);
            (size.saturating_sub(wanted), size)
        } else {
            let mut parts = spec.splitn(2, '-');
            let first: u64 = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
            let last: u64 = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
            (first, last + 1)
        };
        let truncated = {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.ranges.push((start, end));
            short && state.ranges.len() > 1
        };
        let served_end = end.saturating_sub(u64::from(truncated));
        let body = data[start as usize..served_end.min(size) as usize].to_vec();
        let response = Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(
                "content-range",
                format!(
                    "bytes {start}-{last}/{size}",
                    last = served_end.saturating_sub(1)
                ),
            )
            .header("etag", etag)
            .body(Body::from(body))
            .unwrap();
        if rotate {
            double.lock().unwrap_or_else(PoisonError::into_inner).etag = "\"etag-2\"".to_owned();
        }
        response
    }

    /// Starts the archive double on a random port; returns its origin and
    /// shared state.
    async fn spawn_double(
        double: Arc<Mutex<DoubleState>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
            let double = Arc::clone(&double);
            async move { serve_archive(double, uri, headers).await }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, server)
    }

    /// Builds a client with `base`/`rest` URLs, `gap` and `clock`.
    fn archive_at(base: &str, rest: &str, gap: u64, clock: Arc<ManualClock>) -> LighterArchive {
        LighterArchive::with_settings(LighterArchiveSettings {
            base_url: base.to_owned(),
            rest_url: rest.to_owned(),
            coalesce_gap: gap,
            clock,
            ..LighterArchiveSettings::default()
        })
        .unwrap()
    }

    /// Starts the double serving `data` and builds a client over it.
    async fn archive_serving(
        data: Vec<u8>,
        gap: u64,
        clock: Arc<ManualClock>,
    ) -> (
        LighterArchive,
        Arc<Mutex<DoubleState>>,
        tokio::task::JoinHandle<()>,
    ) {
        let double = Arc::new(Mutex::new(state(data)));
        let (origin, server) = spawn_double(Arc::clone(&double)).await;
        let client = archive_at(&origin, &format!("{origin}/api/v1"), gap, clock);
        (client, double, server)
    }

    /// Builds the archive's column schema (the real file's order), minus
    /// `drop`, with `padding` bytes of key-value metadata.
    fn archive_schema(drop: &[&str], padding: usize) -> Schema {
        let columns: [(&str, DataType); 10] = [
            ("id", DataType::Int64),
            ("size", DataType::Int64),
            ("price", DataType::Int64),
            ("usdc_amount", DataType::Int64),
            ("timestamp", DataType::Int64),
            ("tx_hash", DataType::Utf8),
            ("market_id", DataType::Int16),
            ("trade_type", DataType::Utf8),
            ("is_maker_ask", DataType::Boolean),
            ("public_market_index", DataType::Int64),
        ];
        let fields: Fields = columns
            .iter()
            .filter(|(name, _)| !drop.contains(name))
            .map(|(name, data_type)| Field::new(*name, data_type.clone(), true))
            .collect();
        let mut schema = Schema::new(fields);
        if padding > 0 {
            let mut metadata = HashMap::new();
            metadata.insert("pad".to_owned(), "x".repeat(padding));
            schema = schema.with_metadata(metadata);
        }
        schema
    }

    /// Builds one record batch of archive rows in the file's column order.
    fn batch(rows: &[Row], drop: &[&str]) -> RecordBatch {
        let schema = archive_schema(drop, 0);
        let columns: Vec<ArrayRef> = schema
            .fields()
            .iter()
            .map(|field| -> ArrayRef {
                match field.name().as_str() {
                    "id" => Arc::new(Int64Array::from(
                        rows.iter().map(|row| row.0).collect::<Vec<i64>>(),
                    )),
                    "size" => Arc::new(Int64Array::from(
                        rows.iter().map(|row| row.5).collect::<Vec<i64>>(),
                    )),
                    "price" => Arc::new(Int64Array::from(
                        rows.iter().map(|row| row.4).collect::<Vec<i64>>(),
                    )),
                    "usdc_amount" => Arc::new(Int64Array::from(
                        rows.iter().map(|row| row.4 * row.5).collect::<Vec<i64>>(),
                    )),
                    "timestamp" => Arc::new(Int64Array::from(
                        rows.iter()
                            .map(|row| START as i64 + row.1)
                            .collect::<Vec<i64>>(),
                    )),
                    "tx_hash" => Arc::new(StringArray::from(
                        rows.iter()
                            .map(|row| format!("0x{:064x}", row.0))
                            .collect::<Vec<String>>(),
                    )),
                    "market_id" => Arc::new(Int16Array::from(
                        rows.iter().map(|row| row.2).collect::<Vec<i16>>(),
                    )),
                    "trade_type" => Arc::new(StringArray::from(
                        rows.iter()
                            .map(|row| row.7.to_owned())
                            .collect::<Vec<String>>(),
                    )),
                    "is_maker_ask" => Arc::new(BooleanArray::from(
                        rows.iter().map(|row| row.6).collect::<Vec<Option<bool>>>(),
                    )),
                    "public_market_index" => Arc::new(Int64Array::from(
                        rows.iter().map(|row| row.3).collect::<Vec<Option<i64>>>(),
                    )),
                    _ => unreachable!("schema field without a column"),
                }
            })
            .collect();
        RecordBatch::try_new(Arc::new(schema), columns).unwrap()
    }

    /// Writes a Parquet file with one row group per `groups` entry.
    ///
    /// Args:
    ///     groups: Rows of each row group.
    ///     drop: Column names to leave out.
    ///     statistics: Whether column statistics are written.
    ///     padding: Bytes of key-value metadata (to grow the footer).
    ///
    /// Returns:
    ///     The Parquet file's bytes.
    fn parquet_bytes(
        groups: &[Vec<Row>],
        drop: &[&str],
        statistics: bool,
        padding: usize,
    ) -> Vec<u8> {
        let mut buffer = Vec::new();
        let schema = archive_schema(drop, padding);
        let mut properties =
            WriterProperties::builder().set_compression(Compression::ZSTD(Default::default()));
        if !statistics {
            properties = properties.set_statistics_enabled(EnabledStatistics::None);
        }
        let mut writer =
            ArrowWriter::try_new(&mut buffer, Arc::new(schema), Some(properties.build())).unwrap();
        for rows in groups {
            writer.write(&batch(rows, drop)).unwrap();
            // One row group per Python `write_table` call.
            writer.flush().unwrap();
        }
        writer.close().unwrap();
        buffer
    }

    /// Parses the metadata of whole in-memory file bytes.
    fn metadata_of(data: &[u8]) -> ParquetMetaData {
        let mut reader = ParquetMetaDataReader::new();
        reader.try_parse(&Bytes::from(data.to_vec())).unwrap();
        reader.finish().unwrap()
    }

    /// Returns the byte ranges of some column chunks of a file.
    fn chunks(data: &[u8], group: usize, names: &[&str]) -> Vec<(u64, u64)> {
        let metadata = metadata_of(data);
        let order = column_names(&metadata);
        names
            .iter()
            .map(|name| {
                let index = order.iter().position(|existing| existing == name).unwrap();
                chunk_range(metadata.row_group(group).column(index))
            })
            .collect()
    }

    /// Checks whether any fetched range overlaps a span.
    fn touched(fetched: &[(u64, u64)], span: (u64, u64)) -> bool {
        fetched.iter().any(|&(a, b)| a < span.1 && span.0 < b)
    }

    /// Archive days are UTC dates; each has one file URL.
    #[test]
    fn reports_venue_and_day_bounds() {
        let client = LighterArchive::new().unwrap();
        assert_eq!(client.venue(), Venue::Lighter);
        assert!(!client.note().is_empty());
        assert_eq!(day_bounds(day()), (START, END));
        assert_eq!(day_of(START), day());
        assert_eq!(day_of(START - 1), minus_days(day(), 1));
        assert_eq!(client.day_of(END - 1), day());
        assert_eq!(client.day_bounds(day()), (START, END));
        assert_eq!(START, 1_795_219_200_000);
        assert_eq!(END - START, DAY_MS);
        assert_eq!(
            client.url(day()),
            "https://aws-public-blockchain.s3.amazonaws.com/v1.1/lighter/core/\
             mainnet/trades/date=2026-11-21/trades.parquet"
        );
    }

    /// Statistics and the market probe skip row groups; the day is
    /// archived.
    ///
    /// Liquidation and deleverage rows are left out (Lighter's candles do
    /// not count them), a null public index falls back to `market_id`, and
    /// `is_maker_ask` true makes the aggressor a buyer.
    #[tokio::test]
    async fn import_reads_only_needed_chunks_and_archives_the_day() {
        let data = parquet_bytes(
            &[OTHERS.to_vec(), MIXED.to_vec(), QUIET.to_vec()],
            &[],
            true,
            0,
        );
        let (client, double, server) =
            archive_serving(data.clone(), 0, Arc::new(ManualClock(AtomicU64::new(0)))).await;
        let imported = client.import_day(&btc(), day(), 7).await.unwrap();
        assert!(imported.imported);
        assert_eq!(imported.coverage, Some((START, END)));
        let seconds = &imported.seconds;
        assert_eq!(
            seconds
                .iter()
                .map(|bar| bar.start_ms - START)
                .collect::<Vec<_>>(),
            [1_000, 7_000, 86_399_000]
        );
        assert!(seconds.iter().all(|bar| bar.source == SOURCE));
        // Fold the day by hand, as Python's aggregation.fold does.
        assert_eq!(seconds.first().unwrap().open, dec("60000.0"));
        assert_eq!(
            seconds.iter().map(|bar| bar.high).max(),
            Some(dec("60002.0"))
        );
        assert_eq!(
            seconds.iter().map(|bar| bar.low).min(),
            Some(dec("60000.0"))
        );
        assert_eq!(seconds.last().unwrap().close, dec("60000.5"));
        let base: Decimal = seconds.iter().map(|bar| bar.base_volume).sum();
        assert_eq!(base, dec("0.00650"));
        let quote: Decimal = seconds
            .iter()
            .map(|bar| bar.quote_turnover.unwrap_or_default())
            .sum();
        assert_eq!(quote, dec("390.008250"));
        let taker: Decimal = seconds
            .iter()
            .map(|bar| bar.taker_buy_base_volume.unwrap_or_default())
            .sum();
        assert_eq!(taker, dec("0.00400"));
        let count: u64 = seconds.iter().filter_map(|bar| bar.trade_count).sum();
        assert_eq!(count, 4);
        let state = double.lock().unwrap_or_else(PoisonError::into_inner);
        let column_reads = &state.ranges[1..];
        assert!(state.if_match[0].is_none());
        assert!(
            state.if_match[1..]
                .iter()
                .all(|pinned| pinned.as_deref() == Some(ETAG))
        );
        assert_eq!(client.requests(), state.ranges.len() as u64);
        assert_eq!(
            client.bytes_received(),
            state.ranges.iter().map(|&(a, b)| b - a).sum::<u64>()
        );
        let every = [
            "id",
            "size",
            "price",
            "usdc_amount",
            "timestamp",
            "tx_hash",
            "market_id",
            "trade_type",
            "is_maker_ask",
            "public_market_index",
        ];
        assert!(
            !chunks(&data, 0, &every)
                .iter()
                .any(|chunk| touched(column_reads, *chunk))
        );
        assert!(
            !chunks(&data, 1, &["tx_hash", "usdc_amount"])
                .iter()
                .any(|chunk| touched(column_reads, *chunk))
        );
        assert!(
            chunks(&data, 1, &TRADE_COLUMNS)
                .iter()
                .all(|chunk| touched(column_reads, *chunk))
        );
        assert!(touched(
            column_reads,
            chunks(&data, 2, &["public_market_index"])[0]
        ));
        assert!(
            !chunks(&data, 2, &["market_id", "price", "id"])
                .iter()
                .any(|chunk| touched(column_reads, *chunk))
        );
        drop(state);
        server.abort();
    }

    /// The public index identifies a market even where `market_id`
    /// differs.
    #[tokio::test]
    async fn public_index_maps_markets() {
        let data = parquet_bytes(
            &[OTHERS.to_vec(), MIXED.to_vec(), QUIET.to_vec()],
            &[],
            true,
            0,
        );
        let (client, _double, server) =
            archive_serving(data, 0, Arc::new(ManualClock(AtomicU64::new(0)))).await;
        let drv_market = client.market(&drv()).await.unwrap();
        let drv_rows = client.read_day(day(), &drv_market).await.unwrap().unwrap();
        assert_eq!(
            drv_rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            [15, 16]
        );
        let btc_market = client.market(&btc()).await.unwrap();
        let btc_rows = client.read_day(day(), &btc_market).await.unwrap().unwrap();
        assert_eq!(
            btc_rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            [10, 11, 14, 17]
        );
        server.abort();
    }

    /// Any disagreement with the 1d candle rejects the day before writing.
    #[tokio::test]
    async fn a_day_that_does_not_match_its_candle_writes_nothing() {
        let cases = [
            ("volume", json!({"v": 0.0064})),
            ("close", json!({"c": 60000.4})),
            ("high", json!({"h": 60003.0})),
            ("last trade", json!({"i": 16})),
            ("liquidations counted", json!({"v": 0.0165})),
        ];
        for (case, change) in cases {
            let mut mutated = candle();
            mutated
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let double = Arc::new(Mutex::new(DoubleState {
                candles: json!({"code": 200, "r": "1d", "c": [mutated]}),
                ..state(parquet_bytes(&[MIXED.to_vec()], &[], true, 0))
            }));
            let (origin, server) = spawn_double(Arc::clone(&double)).await;
            let client = archive_at(
                &origin,
                &format!("{origin}/api/v1"),
                0,
                Arc::new(ManualClock(AtomicU64::new(0))),
            );
            assert!(client.import_day(&btc(), day(), 0).await.is_err(), "{case}");
            server.abort();
        }
    }

    /// The candle opens at the previous close; empty days need no volume.
    #[test]
    fn matches_folds_the_open_into_high_and_low() {
        let found = DayTotals {
            open: dec("10"),
            high: dec("12"),
            low: dec("9"),
            close: dec("11"),
            base_volume: dec("5"),
            quote_volume: dec("55"),
            last_trade_id: Some(7),
        };
        let gap_up = DayTotals {
            open: dec("8"),
            high: dec("12"),
            low: dec("8"),
            close: dec("11"),
            base_volume: dec("5"),
            quote_volume: dec("55.00001"),
            last_trade_id: None,
        };
        assert!(matches(Some(&found), Some(&found)));
        assert!(matches(Some(&found), Some(&gap_up)));
        let low_gap = DayTotals {
            open: dec("8"),
            high: dec("12"),
            low: dec("9"),
            close: dec("11"),
            base_volume: dec("5"),
            quote_volume: dec("55"),
            last_trade_id: Some(7),
        };
        assert!(!matches(Some(&found), Some(&low_gap)));
        assert!(!matches(Some(&found), None));
        assert!(matches(None, None));
        let zero = DayTotals {
            open: dec("1"),
            high: dec("1"),
            low: dec("1"),
            close: dec("1"),
            base_volume: Decimal::ZERO,
            quote_volume: Decimal::ZERO,
            last_trade_id: Some(3),
        };
        assert!(matches(None, Some(&zero)));
        assert!(!matches(None, Some(&found)));
        assert!(totals(&[], &market(1, 1, 5)).unwrap().is_none());
    }

    /// `is_maker_ask` true is a taker buy; integers scale by decimals.
    #[test]
    fn rows_become_trades_with_the_taker_side() {
        let scale = market(1, 1, 5);
        let rows = vec![
            ArchiveRow {
                timestamp: 1_795_219_200_000,
                id: 5,
                price: 600_001,
                size: 123,
                is_maker_ask: true,
            },
            ArchiveRow {
                timestamp: 1_795_219_200_001,
                id: 6,
                price: 599_999,
                size: 1,
                is_maker_ask: false,
            },
        ];
        let trades = to_trades(&rows, &scale, 9).unwrap();
        assert_eq!(trades.len(), 2);
        assert_eq!(trades[0].side, AggressorSide::Buy);
        assert_eq!(trades[1].side, AggressorSide::Sell);
        assert_eq!(trades[0].trade_id, "5");
        assert_eq!(trades[0].price, dec("60000.1"));
        assert_eq!(trades[0].quantity, dec("0.00123"));
        assert_eq!(trades[0].ts_ms, START);
        assert_eq!(trades[0].received_at_ms, 9);
        assert!(!trades[0].aggregated);
        assert_eq!(scale.quote(600_001i128 * 123).unwrap(), dec("73.800123"));
    }

    /// HTTP 404 means not yet published; it is retried after a while.
    #[tokio::test]
    async fn unpublished_day_is_not_rerequested_until_later() {
        let clock = Arc::new(ManualClock(AtomicU64::new(0)));
        let double = Arc::new(Mutex::new(DoubleState {
            missing: true,
            ..state(Vec::new())
        }));
        let (origin, server) = spawn_double(Arc::clone(&double)).await;
        let client = archive_at(&origin, &format!("{origin}/api/v1"), 0, Arc::clone(&clock));
        for _ in 0..2 {
            let imported = client.import_day(&btc(), day(), 0).await.unwrap();
            assert!(!imported.imported);
        }
        {
            let state = double.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(state.file_calls, 1);
        }
        clock.0.store(2_000_000, Ordering::SeqCst);
        let imported = client.import_day(&btc(), day(), 0).await.unwrap();
        assert!(!imported.imported);
        {
            let state = double.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(state.file_calls, 2);
        }
        assert_eq!(client.prune(START).await, 0);
        assert_eq!(client.prune(END).await, 1);
        server.abort();
    }

    /// A market without trades that day is covered with no aggregates.
    #[tokio::test]
    async fn empty_day_is_covered_when_the_venue_has_no_candle() {
        let double = Arc::new(Mutex::new(DoubleState {
            candles: json!({"code": 200, "r": "1d", "c": []}),
            ..state(parquet_bytes(&[MIXED.to_vec()], &[], true, 0))
        }));
        let (origin, server) = spawn_double(Arc::clone(&double)).await;
        let client = archive_at(
            &origin,
            &format!("{origin}/api/v1"),
            0,
            Arc::new(ManualClock(AtomicU64::new(0))),
        );
        let imported = client.import_day(&quiet(), day(), 0).await.unwrap();
        assert!(imported.imported);
        assert!(imported.seconds.is_empty());
        assert_eq!(imported.coverage, Some((START, END)));
        server.abort();
    }

    /// One case of the key-column vectors: row groups, dropped columns,
    /// whether statistics are written, and the expected choice.
    type KeyCase = (Vec<Vec<Row>>, Vec<&'static str>, bool, Vec<&'static str>);

    /// The key is coalesce(public index, market id); stats prune it.
    #[test]
    fn statistics_choose_the_market_columns() {
        let cases: Vec<KeyCase> = vec![
            (
                vec![MIXED.to_vec()],
                vec![],
                true,
                vec!["public_market_index", "market_id"],
            ),
            (vec![OTHERS.to_vec()], vec![], true, vec![]),
            (
                vec![QUIET.to_vec()],
                vec![],
                true,
                vec!["public_market_index"],
            ),
            (
                vec![vec![(1, 1, 1, None, 1, 1, Some(true), "trade")]],
                vec![],
                true,
                vec!["market_id"],
            ),
            (
                vec![OTHERS.to_vec()],
                vec![],
                false,
                vec!["public_market_index", "market_id"],
            ),
            (
                vec![MIXED.to_vec()],
                vec!["public_market_index"],
                true,
                vec!["market_id"],
            ),
            (
                vec![OTHERS.to_vec()],
                vec!["public_market_index"],
                true,
                vec![],
            ),
        ];
        for (groups, drop, statistics, expected) in cases {
            let data = parquet_bytes(&groups, &drop, statistics, 0);
            let metadata = metadata_of(&data);
            let names = column_names(&metadata);
            let chosen = key_columns(metadata.row_group(0), &names, 1).unwrap();
            assert_eq!(chosen, expected, "{groups:?} {drop:?} {statistics}");
        }
    }

    /// Without `market_id` the market cannot be identified.
    #[test]
    fn a_file_without_market_ids_is_rejected() {
        let data = parquet_bytes(&[MIXED.to_vec()], &["market_id"], true, 0);
        let metadata = metadata_of(&data);
        let names = column_names(&metadata);
        assert!(key_columns(metadata.row_group(0), &names, 1).is_err());
    }

    /// Files of the old layout are read through `market_id` alone.
    #[tokio::test]
    async fn old_files_without_a_public_index_use_market_id() {
        let data = parquet_bytes(&[MIXED.to_vec()], &["public_market_index"], true, 0);
        let (client, _double, server) =
            archive_serving(data, 0, Arc::new(ManualClock(AtomicU64::new(0)))).await;
        let rows = client
            .read_day(day(), &market(1, 1, 5))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            rows.iter().map(|row| row.id).collect::<Vec<_>>(),
            [10, 11, 14, 16, 17]
        );
        server.abort();
    }

    /// A footer longer than the tail read is fetched in a second range.
    #[tokio::test]
    async fn a_large_footer_is_completed_with_a_second_read() {
        let data = parquet_bytes(&[MIXED.to_vec()], &[], true, 100_000);
        let (client, double, server) =
            archive_serving(data.clone(), 0, Arc::new(ManualClock(AtomicU64::new(0)))).await;
        let remote = client.open_file(day()).await.unwrap().unwrap();
        let footer =
            u32::from_le_bytes(data[data.len() - 8..data.len() - 4].try_into().unwrap()) as u64;
        assert!(footer + 8 > TAIL_BYTES);
        let size = data.len() as u64;
        {
            let state = double.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(
                state.ranges[..2].to_vec(),
                vec![
                    (size - TAIL_BYTES, size),
                    (size - 8 - footer, size - TAIL_BYTES)
                ]
            );
        }
        assert_eq!(
            remote.metadata.file_metadata().num_rows(),
            MIXED.len() as i64
        );
        server.abort();
    }

    /// Replies that are not the requested range of a Parquet file fail.
    #[tokio::test]
    async fn bad_footer_replies_fail_the_day() {
        let cases: Vec<(u16, Vec<u8>, Option<&str>)> = vec![
            (200, b"whole file".to_vec(), None),
            (500, vec![], None),
            (206, b"x".to_vec(), Some("?")),
            (206, b"not parquet at all".to_vec(), Some("bytes 0-17/18")),
            (
                206,
                [
                    b"PAR1".to_vec(),
                    vec![0u8; 4],
                    1_000u32.to_le_bytes().to_vec(),
                    b"PAR1".to_vec(),
                ]
                .concat(),
                Some("bytes 0-15/16"),
            ),
        ];
        for (status, body, content_range) in cases {
            let reply = Some((status, body.clone(), content_range.map(str::to_owned)));
            let double = Arc::new(Mutex::new(DoubleState {
                reply,
                ..state(Vec::new())
            }));
            let (origin, server) = spawn_double(Arc::clone(&double)).await;
            let client = archive_at(
                &origin,
                &format!("{origin}/api/v1"),
                0,
                Arc::new(ManualClock(AtomicU64::new(0))),
            );
            assert!(
                client.import_day(&btc(), day(), 0).await.is_err(),
                "{status} {content_range:?}"
            );
            server.abort();
        }
    }

    /// Unreachable hosts, a changed file and short bodies are errors.
    #[tokio::test]
    async fn transport_errors_changes_and_short_ranges_fail_the_day() {
        let data = parquet_bytes(&[MIXED.to_vec()], &[], true, 0);
        // An unreachable archive host.
        let double = Arc::new(Mutex::new(state(data.clone())));
        let (origin, server) = spawn_double(Arc::clone(&double)).await;
        let client = LighterArchive::with_settings(LighterArchiveSettings {
            base_url: "http://127.0.0.1:9".to_owned(),
            rest_url: format!("{origin}/api/v1"),
            coalesce_gap: 0,
            clock: Arc::new(ManualClock(AtomicU64::new(0))),
            ..LighterArchiveSettings::default()
        })
        .unwrap();
        assert!(client.import_day(&btc(), day(), 0).await.is_err());
        server.abort();
        // A file that changes under the reader.
        let double = Arc::new(Mutex::new(DoubleState {
            rotate_etag: true,
            ..state(data.clone())
        }));
        let (origin, server) = spawn_double(Arc::clone(&double)).await;
        let client = archive_at(
            &origin,
            &format!("{origin}/api/v1"),
            0,
            Arc::new(ManualClock(AtomicU64::new(0))),
        );
        assert!(client.import_day(&btc(), day(), 0).await.is_err());
        server.abort();
        // Column ranges one byte short.
        let double = Arc::new(Mutex::new(DoubleState {
            short_ranges: true,
            ..state(data)
        }));
        let (origin, server) = spawn_double(Arc::clone(&double)).await;
        let client = archive_at(
            &origin,
            &format!("{origin}/api/v1"),
            0,
            Arc::new(ManualClock(AtomicU64::new(0))),
        );
        assert!(client.import_day(&btc(), day(), 0).await.is_err());
        server.abort();
    }

    /// Missing columns, null fields and foreign days reject the import.
    #[tokio::test]
    async fn malformed_files_are_rejected() {
        let cases: Vec<(Vec<Row>, Vec<&'static str>)> = vec![
            (MIXED.to_vec(), vec!["is_maker_ask"]),
            (
                vec![(10, 1_000, 1, Some(1), 600_000, 100, None, "trade")],
                vec![],
            ),
            (
                vec![(
                    10,
                    86_400_000,
                    1,
                    Some(1),
                    600_000,
                    100,
                    Some(true),
                    "trade",
                )],
                vec![],
            ),
        ];
        for (rows, drop) in cases {
            let data = parquet_bytes(std::slice::from_ref(&rows), &drop, true, 0);
            let (client, _double, server) =
                archive_serving(data, 0, Arc::new(ManualClock(AtomicU64::new(0)))).await;
            assert!(
                client.import_day(&btc(), day(), 0).await.is_err(),
                "{rows:?} {drop:?}"
            );
            server.abort();
        }
    }

    /// Markets are listed once per TTL; unknown or malformed ones fail.
    #[tokio::test]
    async fn market_list_is_cached_and_validated() {
        let clock = Arc::new(ManualClock(AtomicU64::new(0)));
        let double = Arc::new(Mutex::new(state(Vec::new())));
        let (origin, server) = spawn_double(Arc::clone(&double)).await;
        let client = archive_at(&origin, &format!("{origin}/api/v1"), 0, Arc::clone(&clock));
        assert_eq!(client.market(&btc()).await.unwrap(), market(1, 1, 5));
        assert_eq!(client.market(&drv()).await.unwrap(), market(4099, 5, 1));
        {
            let state = double.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(state.books_calls, 1);
        }
        assert!(matches!(
            client.market(&nope()).await,
            Err(MarketError::NotFound(_))
        ));
        clock.0.store(4_000_000, Ordering::SeqCst);
        {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.books = json!({"order_books": [{"symbol": "BTC", "market_type": "perp"}]});
        }
        assert!(matches!(
            client.market(&btc()).await,
            Err(MarketError::Unavailable)
        ));
        {
            let state = double.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(state.books_calls, 2);
        }
        server.abort();
    }

    /// Only the candle starting at the day counts; malformed ones fail.
    #[tokio::test]
    async fn candles_are_read_for_the_day_only() {
        let double = Arc::new(Mutex::new(state(Vec::new())));
        let (origin, server) = spawn_double(Arc::clone(&double)).await;
        let client = archive_at(
            &origin,
            &format!("{origin}/api/v1"),
            0,
            Arc::new(ManualClock(AtomicU64::new(0))),
        );
        let scale = market(1, 1, 5);
        {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            let mut shifted = candle();
            shifted["t"] = json!(START - DAY_MS);
            state.candles = json!({"c": [shifted]});
        }
        assert!(
            client
                .expected_totals(&scale, day())
                .await
                .unwrap()
                .is_none()
        );
        {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.candles = json!({"c": [candle()]});
        }
        let expected = client
            .expected_totals(&scale, day())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            expected,
            DayTotals {
                open: dec("59999.0"),
                high: dec("60002.0"),
                low: dec("59999.0"),
                close: dec("60000.5"),
                base_volume: dec("0.00650"),
                quote_volume: dec("390.008250"),
                last_trade_id: Some(17),
            }
        );
        {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            let mut without_id = candle();
            without_id.as_object_mut().unwrap().remove("i");
            state.candles = json!({"c": [without_id]});
        }
        let found = client
            .expected_totals(&scale, day())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.last_trade_id, None);
        {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.candles = json!({"c": [{"t": START}]});
        }
        assert!(client.expected_totals(&scale, day()).await.is_err());
        server.abort();
    }

    /// Reads may span adjacent buffers; unfetched bytes fail.
    #[test]
    fn sparse_file_serves_fetched_ranges_only() {
        let mut view = SparseFile::new(
            13,
            [
                (0, b"abc".to_vec()),
                (3, b"def".to_vec()),
                (10, b"xyz".to_vec()),
            ],
        );
        let mut buf = [0u8; 6];
        view.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"abcdef");
        assert_eq!(view.stream_position().unwrap(), 6);
        view.seek(SeekFrom::End(-3)).unwrap();
        assert_eq!(view.stream_position().unwrap(), 10);
        let mut rest = Vec::new();
        view.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"xyz");
        let mut buf = [0u8; 5];
        assert_eq!(view.read(&mut buf).unwrap(), 0);
        view.seek(SeekFrom::Current(-12)).unwrap();
        assert_eq!(view.stream_position().unwrap(), 1);
        let mut buf = [0u8; 2];
        view.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"bc");
        view.seek(SeekFrom::Start(5)).unwrap();
        let mut buf = [0u8; 3];
        let error = view.read(&mut buf).unwrap_err();
        assert!(error.to_string().contains("byte 6"), "{error}");
        let mut empty = SparseFile::new(4, [(2, b"zz".to_vec())]);
        let mut buf = [0u8; 1];
        let error = empty.read(&mut buf).unwrap_err();
        assert!(error.to_string().contains("byte 0"), "{error}");
    }

    /// Touching ranges always merge; others merge within the gap.
    #[test]
    fn coalesce_merges_close_ranges() {
        let ranges = [(10, 20), (0, 5), (20, 30), (100, 110)];
        assert_eq!(coalesce(&ranges, 0), [(0, 5), (10, 30), (100, 110)]);
        assert_eq!(coalesce(&ranges, 70), [(0, 110)]);
    }
}
