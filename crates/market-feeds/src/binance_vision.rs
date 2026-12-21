// SPDX-License-Identifier: MIT
//! Binance public data archive (data.binance.vision): USDⓈ-M aggTrades.
//!
//! Binance publishes every USDⓈ-M futures aggregate trade as free, keyless
//! downloads (verified live 2026-11-23):
//!
//! * daily `data/futures/um/daily/aggTrades/{SYMBOL}/{SYMBOL}-aggTrades-
//!   YYYY-MM-DD.zip` (monthly files under `monthly/` with `YYYY-MM`), each
//!   with a `.CHECKSUM` file beside it holding `<sha256>  <name>`;
//! * one CSV per zip with the columns `agg_trade_id, price, quantity,
//!   first_trade_id, last_trade_id, transact_time, is_buyer_maker`. Files
//!   from late 2022 on start with that header line; older files have none,
//!   so the header is optional. `transact_time` is epoch milliseconds
//!   (spot files switched to microseconds in 2025, so values above 10^14
//!   are scaled);
//! * `is_buyer_maker` equals the REST/stream `m` flag, so `true` means the
//!   aggressor sold. A day's rows sum exactly to that day's 1d kline;
//! * a day's file appears the next day, so today's and, until the morning
//!   UTC, yesterday's trades come only from the REST window or the live
//!   stream.
//!
//! Downloads stream to disk (no whole file in memory) while hashing, are
//! verified against the checksum, and are cached per day; concurrency is
//! bounded and a missing day is not re-requested for 30 minutes.
//!
//! Deviations from the Python service (frozen Rust contracts):
//!
//! * [`DayArchive::import_day`] returns the folded day ([`DayImport`])
//!   instead of writing through a sink; the engine's recorder persists.
//! * Archive bars carry the venue's `.trades` source label: the [`Source`]
//!   contract accepts only `{origin}.{transport}` labels, so Python's
//!   `binance.trades.vision` has no counterpart here.
//! * The missing-day pacing clock is an injected [`Clock`] (Python injects
//!   `time.monotonic`).

use crate::{
    day_archive::{DayArchive, DayImport},
    normalize::exact_decimal,
};
use futures_util::future::BoxFuture;
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use joseph_contracts::{Instrument, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError, Span,
    recorded::archivable_seconds,
    trades::{AggressorSide, Trade, TradeCoverage},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    sync::{Mutex as AsyncMutex, Semaphore},
};

/// Public origin of the Binance data archive.
pub const BASE_URL: &str = "https://data.binance.vision";
/// Path template of a daily aggTrades zip.
const DAILY_PATH: &str = "data/futures/um/daily/aggTrades/{symbol}/{symbol}-aggTrades-{day}.zip";
/// Source label of the archive's bars (Python: `binance.trades.vision`,
/// which the frozen `Source` contract cannot express).
const SOURCE: Source = Source::new(Venue::Binance, Transport::Trades);
/// One day in milliseconds.
pub const DAY_MS: u64 = 86_400_000;
/// Columns of an aggTrades CSV, in positional (header-less) order.
const COLUMNS: [&str; 7] = [
    "agg_trade_id",
    "price",
    "quantity",
    "first_trade_id",
    "last_trade_id",
    "transact_time",
    "is_buyer_maker",
];
/// Times above this are microseconds (milliseconds have 13 digits).
const MICROS_ABOVE: u64 = 100_000_000_000_000;
/// Milliseconds before a day found unpublished is requested again.
const MISSING_RETRY_MS: u64 = 1_800_000;
/// Capability note describing the archive.
const NOTE: &str = "Older seconds history is imported from the official data.binance.vision daily aggTrades archive (sha256 verified); a day's file appears the next day, so the newest day comes from the REST window and live recording.";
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

/// Tuning knobs of [`BinanceVision`]; the defaults mirror the Python service.
pub struct BinanceVisionSettings {
    /// Archive host; tests point it at a double.
    pub base_url: String,
    /// Concurrent downloads (at least 1).
    pub max_concurrency: usize,
    /// Per-request timeout of the client built here.
    pub timeout: Duration,
    /// Clock of the missing-day retry window (Python: `time.monotonic`).
    pub clock: Arc<dyn Clock>,
}

impl Default for BinanceVisionSettings {
    /// Uses the public origin, two downloads, a 120 s timeout and the wall clock.
    fn default() -> Self {
        Self {
            base_url: BASE_URL.to_owned(),
            max_concurrency: 2,
            timeout: Duration::from_secs(120),
            clock: Arc::new(SystemClock),
        }
    }
}

/// Downloads serialized per (symbol, day), so concurrent calls fetch once.
type DayLocks = Mutex<HashMap<(String, Date), Arc<AsyncMutex<()>>>>;

/// Downloads, verifies and caches daily USDⓈ-M aggTrades archives.
pub struct BinanceVision {
    cache_dir: PathBuf,
    http: reqwest::Client,
    base: String,
    downloads: Arc<Semaphore>,
    locks: DayLocks,
    missing: Mutex<HashMap<(String, Date), u64>>,
    clock: Arc<dyn Clock>,
}

impl BinanceVision {
    /// Builds the downloader caching verified zips under `cache_dir` with
    /// the default [`BinanceVisionSettings`]. Returns Unavailable if the
    /// HTTP client cannot initialize.
    ///
    /// Args:
    ///     cache_dir: Cache directory of verified zips (created on demand).
    pub fn new(cache_dir: impl Into<PathBuf>) -> Result<Self, MarketError> {
        Self::with_settings(cache_dir, BinanceVisionSettings::default())
    }

    /// Builds the downloader with `settings`. Returns Unavailable if the
    /// HTTP client cannot initialize.
    ///
    /// Args:
    ///     cache_dir: Cache directory of verified zips (created on demand).
    ///     settings: Tuning knobs; see [`BinanceVisionSettings`].
    pub fn with_settings(
        cache_dir: impl Into<PathBuf>,
        settings: BinanceVisionSettings,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            cache_dir: cache_dir.into(),
            http: reqwest::Client::builder()
                .timeout(settings.timeout)
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(USER_AGENT)
                .build()
                .map_err(|_| MarketError::Unavailable)?,
            base: settings.base_url.trim_end_matches('/').to_owned(),
            downloads: Arc::new(Semaphore::new(settings.max_concurrency.max(1))),
            locks: Mutex::new(HashMap::new()),
            missing: Mutex::new(HashMap::new()),
            clock: settings.clock,
        })
    }

    /// Returns the download URL of a daily file.
    ///
    /// Args:
    ///     symbol: Binance symbol such as `BTCUSDT`.
    ///     day: UTC date.
    ///
    /// Returns:
    ///     URL of the day's zip.
    pub fn url(&self, symbol: &str, day: Date) -> String {
        let path = DAILY_PATH
            .replace("{symbol}", symbol)
            .replace("{day}", &day.to_string());
        format!("{}/{}", self.base, path)
    }

    /// Returns where a verified daily file is cached (may not exist yet).
    ///
    /// Args:
    ///     symbol: Binance symbol.
    ///     day: UTC date.
    ///
    /// Returns:
    ///     `{cache_dir}/{symbol}/{symbol}-aggTrades-YYYY-MM-DD.zip`.
    pub fn cached_path(&self, symbol: &str, day: Date) -> PathBuf {
        self.cache_dir.join(symbol).join(file_name(symbol, day))
    }

    /// Returns the verified daily archive, downloading it once.
    ///
    /// A day found unpublished is not requested again for 30 minutes;
    /// `None` is returned meanwhile. The download streams to a `.part`
    /// file while hashing and is moved into place only when its sha256
    /// matches the published `.CHECKSUM` file.
    ///
    /// Args:
    ///     symbol: Binance symbol.
    ///     day: UTC date.
    ///
    /// Returns:
    ///     Path of the cached zip, or `None` when Binance has not published
    ///     it (yet).
    ///
    /// Returns Unavailable when the checksum file is unreadable, the
    /// download does not match it, or transport or HTTP errors occur (a
    /// partly written file is removed after a transport error).
    pub async fn daily_zip(&self, symbol: &str, day: Date) -> Result<Option<PathBuf>, MarketError> {
        let lock = self.day_lock(symbol, day);
        let _guard = lock.lock().await;
        let final_path = self.cached_path(symbol, day);
        if final_path.exists() {
            return Ok(Some(final_path));
        }
        let key = (symbol.to_owned(), day);
        let missed = self
            .missing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .copied();
        if let Some(missed) = missed
            && self.clock.now_ms().saturating_sub(missed) < MISSING_RETRY_MS
        {
            return Ok(None);
        }
        let _permit = self
            .downloads
            .acquire()
            .await
            .map_err(|_| MarketError::Unavailable)?;
        let url = self.url(symbol, day);
        let Some(text) = self.get_text(&format!("{url}.CHECKSUM")).await? else {
            self.remember_missing(&key);
            return Ok(None);
        };
        let expected = parse_checksum(&text)?;
        if let Some(parent) = final_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|_| MarketError::Unavailable)?;
        }
        let part = final_path.with_extension("part");
        let Some(actual) = self.download(&url, &part).await? else {
            self.remember_missing(&key);
            return Ok(None);
        };
        if actual != expected {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(MarketError::Unavailable);
        }
        tokio::fs::rename(&part, &final_path)
            .await
            .map_err(|_| MarketError::Unavailable)?;
        self.forget_missing(&key);
        Ok(Some(final_path))
    }

    /// Deletes a cached file (after it failed to parse).
    ///
    /// Args:
    ///     symbol: Binance symbol.
    ///     day: UTC date.
    pub async fn discard(&self, symbol: &str, day: Date) {
        let _ = tokio::fs::remove_file(self.cached_path(symbol, day)).await;
    }

    /// Returns the per-(symbol, day) download lock, creating it on first
    /// use, so concurrent calls for one day download once.
    fn day_lock(&self, symbol: &str, day: Date) -> Arc<AsyncMutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        locks.entry((symbol.to_owned(), day)).or_default().clone()
    }

    /// Remembers a day Binance has not published, for the retry window.
    fn remember_missing(&self, key: &(String, Date)) {
        let now = self.clock.now_ms();
        self.missing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone(), now);
    }

    /// Forgets a missing-day marker after a successful download.
    fn forget_missing(&self, key: &(String, Date)) {
        self.missing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
    }

    /// Fetches a small text file; `None` when the file does not exist
    /// (HTTP 403 or 404).
    async fn get_text(&self, url: &str) -> Result<Option<String>, MarketError> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|_| MarketError::Unavailable)?;
        let status = response.status().as_u16();
        if matches!(status, 403 | 404) {
            return Ok(None);
        }
        if status >= 400 {
            return Err(MarketError::Unavailable);
        }
        response
            .text()
            .await
            .map(Some)
            .map_err(|_| MarketError::Unavailable)
    }

    /// Streams a file to disk while hashing it; returns its lower-case hex
    /// sha256, or `None` when the file does not exist (HTTP 403 or 404).
    /// A partly written `target` is removed after a transport error.
    async fn download(&self, url: &str, target: &Path) -> Result<Option<String>, MarketError> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|_| MarketError::Unavailable)?;
        let status = response.status().as_u16();
        if matches!(status, 403 | 404) {
            return Ok(None);
        }
        if status >= 400 {
            return Err(MarketError::Unavailable);
        }
        let mut file = tokio::fs::File::create(target)
            .await
            .map_err(|_| MarketError::Unavailable)?;
        let mut hasher = Sha256::new();
        let mut response = response;
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(_) => {
                    let _ = tokio::fs::remove_file(target).await;
                    return Err(MarketError::Unavailable);
                }
            };
            hasher.update(&chunk);
            if file.write_all(&chunk).await.is_err() {
                let _ = tokio::fs::remove_file(target).await;
                return Err(MarketError::Unavailable);
            }
        }
        let digest = hasher.finalize();
        Ok(Some(
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        ))
    }
}

/// Returns 00:00 UTC of `day` in epoch milliseconds.
///
/// Args:
///     day: UTC date.
///
/// Returns:
///     Epoch milliseconds; days outside the representable range clamp to
///     zero (the archive starts in 2017).
pub fn day_start_ms(day: Date) -> u64 {
    let Ok(zoned) = day.to_zoned(TimeZone::UTC) else {
        return 0;
    };
    u64::try_from(zoned.timestamp().as_millisecond()).unwrap_or(0)
}

/// Returns the UTC date of epoch `ts_ms`.
///
/// Args:
///     ts_ms: Epoch milliseconds.
///
/// Returns:
///     UTC date; values outside the representable range clamp to its edge.
pub fn utc_day(ts_ms: u64) -> Date {
    let Ok(ms) = i64::try_from(ts_ms) else {
        return Date::MAX;
    };
    Timestamp::from_millisecond(ms)
        .map(|time| time.to_zoned(TimeZone::UTC).date())
        .unwrap_or(Date::MAX)
}

/// Returns the archive file name of a symbol and day.
///
/// Args:
///     symbol: Binance symbol such as `BTCUSDT`.
///     day: UTC date.
///
/// Returns:
///     `{SYMBOL}-aggTrades-YYYY-MM-DD.zip`.
pub fn file_name(symbol: &str, day: Date) -> String {
    format!("{symbol}-aggTrades-{day}.zip")
}

/// Extracts the sha256 digest from a `.CHECKSUM` file.
///
/// Args:
///     text: File content (`<hex digest>  <file name>`).
///
/// Returns:
///     Lower-case hex digest.
///
/// Returns Unavailable when no 64-digit hex digest is present.
pub fn parse_checksum(text: &str) -> Result<String, MarketError> {
    let digest = text
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(MarketError::Unavailable);
    }
    Ok(digest)
}

/// Checks whether `text` is a non-empty run of ASCII digits (Python's
/// `str.isdigit` on CSV fields).
fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Parses aggTrades CSV lines (header optional) into trades.
///
/// Files from late 2022 on start with a header line naming the columns;
/// older files have none, so the first row decides: digits mean positional
/// columns, text means a header that must name every column.
/// `transact_time` above [`MICROS_ABOVE`] is microseconds and is scaled to
/// milliseconds; `is_buyer_maker` true means the aggressor sold.
///
/// Args:
///     lines: CSV text of one day's file.
///     received_ms: Receipt time stamped on the trades, epoch milliseconds.
///
/// Returns:
///     Trades in file order.
///
/// Returns Unavailable on a malformed row, an unexpected header or a short
/// row.
pub fn parse_rows(lines: impl Read, received_ms: u64) -> Result<Vec<Trade>, MarketError> {
    let invalid = || MarketError::Unavailable;
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(lines);
    // Column positions and the row width they were mapped against.
    let mut layout: Option<([usize; COLUMNS.len()], usize)> = None;
    let mut trades = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|_| invalid())?;
        let row: Vec<&str> = record.iter().collect();
        if row.is_empty() {
            continue;
        }
        if layout.is_none() {
            // Only files from late 2022 on start with a header line.
            if is_digits(row[0].trim()) {
                layout = Some(([0, 1, 2, 3, 4, 5, 6], COLUMNS.len()));
            } else {
                let names: Vec<String> = row.iter().map(|name| name.trim().to_owned()).collect();
                if COLUMNS
                    .iter()
                    .any(|column| !names.iter().any(|name| name == column))
                {
                    return Err(invalid());
                }
                let mut positions = [usize::MAX; COLUMNS.len()];
                for (index, name) in names.iter().enumerate() {
                    if let Some(position) = COLUMNS.iter().position(|wanted| wanted == name) {
                        positions[position] = index;
                    }
                }
                // Python's width is the name-to-index dict's length:
                // the count of distinct header names.
                let mut unique: Vec<&str> = Vec::new();
                for name in &names {
                    if !unique.contains(&name.as_str()) {
                        unique.push(name);
                    }
                }
                layout = Some((positions, unique.len()));
                // The header line names the columns; it is not a trade.
                continue;
            }
        }
        let Some((layout, width)) = layout else {
            continue;
        };
        if row.len() < width {
            return Err(invalid());
        }
        let ts: u64 = row[layout[5]].trim().parse().map_err(|_| invalid())?;
        let ts = if ts > MICROS_ABOVE { ts / 1000 } else { ts };
        let maker = match row[layout[6]].trim().to_ascii_lowercase().as_str() {
            "true" => true,
            "false" => false,
            _ => return Err(invalid()),
        };
        trades.push(Trade {
            trade_id: row[layout[0]].to_owned(),
            ts_ms: ts,
            received_at_ms: received_ms,
            price: exact_decimal(row[layout[1]].trim())?,
            quantity: exact_decimal(row[layout[2]].trim())?,
            quote_quantity: None,
            side: if maker {
                AggressorSide::Sell
            } else {
                AggressorSide::Buy
            },
            aggregated: true,
        });
    }
    Ok(trades)
}

/// Returns the day stamp of a cached file name matching
/// `*-aggTrades-*.zip`, as the retention glob reads it.
fn archive_stamp(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".zip")?;
    stem.rsplit_once("-aggTrades-").map(|(_, stamp)| stamp)
}

/// Reads one cached day: opens its single CSV, parses the trades and
/// checks every one against the day's bounds. Runs on the blocking pool
/// (Python's `asyncio.to_thread`).
fn read_day(path: &Path, day: Date, received_ms: u64) -> Result<Vec<Trade>, MarketError> {
    let invalid = || MarketError::Unavailable;
    let file = std::fs::File::open(path).map_err(|_| invalid())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| invalid())?;
    let names: Vec<String> = archive
        .file_names()
        .filter_map(Result::ok)
        .map(|name| name.into_owned())
        .filter(|name| name.ends_with(".csv"))
        .collect();
    if names.len() != 1 {
        return Err(invalid());
    }
    let entry = archive.by_name(&names[0]).map_err(|_| invalid())?;
    let trades = parse_rows(std::io::BufReader::new(entry), received_ms)?;
    let start = day_start_ms(day);
    let end = start + DAY_MS;
    if trades
        .iter()
        .any(|trade| trade.ts_ms < start || trade.ts_ms >= end)
    {
        return Err(invalid());
    }
    Ok(trades)
}

impl DayArchive for BinanceVision {
    /// Returns the venue whose trades the archive holds.
    fn venue(&self) -> Venue {
        Venue::Binance
    }

    /// Returns the capability note describing the archive.
    fn note(&self) -> &'static str {
        NOTE
    }

    /// Returns the archive (UTC) day containing a time.
    fn day_of(&self, ts_ms: u64) -> Date {
        utc_day(ts_ms)
    }

    /// Returns the `[start, end)` of an archive (UTC) day.
    fn day_bounds(&self, day: Date) -> Span {
        let start = day_start_ms(day);
        (start, start + DAY_MS)
    }

    /// Archives one day of an instrument's trades from the archive.
    ///
    /// Parsing runs on the blocking pool so the executor stays free; a
    /// file that fails to parse is discarded. `imported` is false when the
    /// day is not published.
    fn import_day(
        &self,
        instrument: &Instrument,
        day: Date,
        received_ms: u64,
    ) -> BoxFuture<'_, Result<DayImport, MarketError>> {
        let instrument = instrument.clone();
        Box::pin(async move {
            let symbol = instrument.venue_market_id().to_owned();
            let Some(path) = self.daily_zip(&symbol, day).await? else {
                return Ok(DayImport {
                    seconds: Vec::new(),
                    coverage: None,
                    imported: false,
                });
            };
            let parsed = tokio::task::spawn_blocking(move || -> Result<DayImport, MarketError> {
                let trades = read_day(&path, day, received_ms)?;
                let start = day_start_ms(day);
                let coverage = TradeCoverage {
                    trades,
                    from_ms: start,
                    to_ms: start + DAY_MS,
                };
                let (seconds, window) =
                    archivable_seconds(&coverage, &instrument, SOURCE, received_ms);
                Ok(DayImport {
                    seconds,
                    coverage: window,
                    imported: true,
                })
            })
            .await;
            match parsed {
                Ok(Ok(imported)) => Ok(imported),
                Ok(Err(_)) | Err(_) => {
                    self.discard(&symbol, day).await;
                    Err(MarketError::Unavailable)
                }
            }
        })
    }

    /// Deletes cached files of days entirely before a cut-off and returns
    /// the number of files deleted.
    fn prune(&self, before_ms: u64) -> BoxFuture<'_, usize> {
        Box::pin(async move {
            let mut deleted = 0;
            let Ok(mut symbols) = tokio::fs::read_dir(&self.cache_dir).await else {
                return 0;
            };
            while let Ok(Some(symbol)) = symbols.next_entry().await {
                let Ok(mut files) = tokio::fs::read_dir(symbol.path()).await else {
                    continue;
                };
                while let Ok(Some(file)) = files.next_entry().await {
                    let name = file.file_name().to_string_lossy().into_owned();
                    let Some(stamp) = archive_stamp(&name) else {
                        continue;
                    };
                    let Ok(day) = stamp.parse::<Date>() else {
                        continue;
                    };
                    if day_start_ms(day) + DAY_MS <= before_ms
                        && file.file_type().await.is_ok_and(|kind| kind.is_file())
                        && tokio::fs::remove_file(file.path()).await.is_ok()
                    {
                        deleted += 1;
                    }
                }
            }
            deleted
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
    use axum::{
        Router,
        http::{StatusCode, Uri},
        response::{IntoResponse, Response},
    };
    use joseph_contracts::{Candle, FeedState, Timeframe};
    use joseph_market_core::{
        recorded::archivable,
        trade_bars::{BarLabels, bars_from_coverage},
    };
    use rust_decimal::Decimal;
    use std::{
        io::Write as _,
        sync::atomic::{AtomicU64, Ordering},
    };
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    /// The captured head of a real BTCDOMUSDT daily file (Python fixture
    /// `vision_aggtrades_head.csv`): 40 trades, header and all.
    const CSV: &str = "agg_trade_id,price,quantity,first_trade_id,last_trade_id,transact_time,is_buyer_maker\n\
        51387216,5841.1,0.013,92534411,92534412,1795219200379,false\n\
        51387217,5841.5,0.152,92534413,92534414,1795219200381,false\n\
        51387218,5841.9,0.007,92534415,92534416,1795219200381,false\n\
        51387219,5841.4,0.001,92534417,92534417,1795219201542,true\n\
        51387220,5841.2,0.014,92534418,92534418,1795219204368,false\n\
        51387221,5841.3,0.013,92534419,92534419,1795219204368,false\n\
        51387222,5841.8,0.013,92534420,92534420,1795219204368,false\n\
        51387223,5842.0,0.046,92534421,92534421,1795219204368,false\n\
        51387224,5841.9,0.013,92534422,92534422,1795219207060,false\n\
        51387225,5842.0,0.037,92534423,92534423,1795219207060,false\n\
        51387226,5842.1,0.631,92534424,92534424,1795219207060,false\n\
        51387227,5842.5,0.001,92534425,92534425,1795219207060,false\n\
        51387228,5842.7,0.448,92534426,92534427,1795219207060,false\n\
        51387229,5842.9,0.014,92534428,92534429,1795219207060,false\n\
        51387230,5843.2,0.08,92534430,92534430,1795219207060,false\n\
        51387231,5843.5,0.08,92534431,92534431,1795219207060,false\n\
        51387232,5843.7,0.001,92534432,92534432,1795219207060,false\n\
        51387233,5843.8,0.406,92534433,92534434,1795219207060,false\n\
        51387234,5843.9,0.012,92534435,92534435,1795219207060,false\n\
        51387235,5843.1,0.013,92534436,92534436,1795219207120,true\n\
        51387236,5842.3,0.007,92534437,92534437,1795219207120,true\n\
        51387237,5842.1,0.03,92534438,92534438,1795219208385,false\n\
        51387238,5842.0,0.026,92534439,92534440,1795219211819,true\n\
        51387239,5841.7,0.043,92534441,92534441,1795219211819,true\n\
        51387240,5841.7,0.021,92534442,92534442,1795219219845,true\n\
        51387241,5841.2,0.013,92534443,92534443,1795219220219,false\n\
        51387242,5841.4,0.01,92534444,92534444,1795219220219,false\n\
        51387243,5841.1,0.004,92534445,92534446,1795219220983,true\n\
        51387244,5840.5,0.004,92534447,92534448,1795219221013,true\n\
        51387245,5840.9,0.013,92534449,92534449,1795219226106,true\n\
        51387246,5840.7,0.008,92534450,92534450,1795219226106,true\n\
        51387247,5841.0,0.013,92534451,92534451,1795219228334,false\n\
        51387248,5841.1,0.004,92534452,92534452,1795219228334,false\n\
        51387249,5841.2,0.013,92534453,92534453,1795219228334,false\n\
        51387250,5841.5,0.011,92534454,92534454,1795219228334,false\n\
        51387251,5841.6,0.027,92534455,92534455,1795219228334,false\n\
        51387252,5841.2,0.013,92534456,92534456,1795219228673,false\n\
        51387253,5841.5,0.004,92534457,92534457,1795219228673,false\n\
        51387254,5841.1,0.001,92534458,92534458,1795219229391,false\n\
        51387255,5841.1,0.006,92534459,92534459,1795219230909,false";

    /// The published `.CHECKSUM` body of the captured zip.
    const CHECKSUM: &str = "86964c96459ba7aa9d66ea7d852555d5f1f75463a26df9ee83eb1cde61bdb4c9  BTCDOMUSDT-aggTrades-2026-11-21.zip\n";

    /// The CSV member name inside the captured day's zip.
    const MEMBER: &str = "BTCDOMUSDT-aggTrades-2026-11-21.csv";

    /// 2026-11-21, the captured day.
    fn day() -> Date {
        "2026-11-21".parse().unwrap()
    }

    /// Returns `day` minus `count` days.
    fn minus_days(day: Date, count: i64) -> Date {
        day.checked_sub(jiff::Span::new().days(count)).unwrap()
    }

    /// The BTCDOMUSDT instrument of the captures.
    fn btc_dom() -> Instrument {
        "binance:perp:BTCDOMUSDT".parse().unwrap()
    }

    /// Zips CSV text like Binance does (deflated).
    fn zip_bytes(text: &str, name: &str) -> Vec<u8> {
        let mut buffer = std::io::Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buffer);
            writer
                .start_file(
                    name,
                    SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(text.as_bytes()).unwrap();
            writer.finish().unwrap();
        }
        buffer.into_inner()
    }

    /// Builds the `.CHECKSUM` body of `payload`.
    fn checksum_body(payload: &[u8]) -> String {
        let digest = Sha256::digest(payload);
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("{hex}  BTCDOMUSDT-aggTrades-2026-11-21.zip\n")
    }

    /// Returns a fresh cache directory for a test.
    fn cache_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "joseph-binance-vision-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Lists leftover partial downloads.
    fn part_files(root: &Path) -> Vec<PathBuf> {
        fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path
                    .extension()
                    .is_some_and(|extension| extension == "part")
                {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        walk(root, &mut found);
        found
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
        checksum: String,
        /// `None` serves the body with HTTP 200; `Some` serves that status.
        checksum_status: Option<u16>,
        zip: Vec<u8>,
        zip_status: Option<u16>,
        slow_checksum: bool,
        checksum_calls: usize,
        zip_calls: usize,
        active: usize,
        peak: usize,
    }

    /// Serves a day's `.CHECKSUM` and zip, recording calls and the peak
    /// concurrent checksum count.
    async fn serve_vision(double: Arc<Mutex<DoubleState>>, uri: Uri) -> Response {
        let path = uri.path().to_string();
        if path.ends_with(".CHECKSUM") {
            let (body, status, slow) = {
                let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
                state.checksum_calls += 1;
                state.active += 1;
                state.peak = state.peak.max(state.active);
                (
                    state.checksum.clone(),
                    state.checksum_status,
                    state.slow_checksum,
                )
            };
            if slow {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            double.lock().unwrap_or_else(PoisonError::into_inner).active -= 1;
            return match status {
                Some(status) => StatusCode::from_u16(status).unwrap().into_response(),
                None => body.into_response(),
            };
        }
        let (body, status) = {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.zip_calls += 1;
            (state.zip.clone(), state.zip_status)
        };
        match status {
            Some(status) => StatusCode::from_u16(status).unwrap().into_response(),
            None => body.into_response(),
        }
    }

    /// Starts the archive double on a random port; returns its origin and
    /// shared state.
    async fn spawn_vision(
        double: Arc<Mutex<DoubleState>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().fallback(move |uri: Uri| {
            let double = Arc::clone(&double);
            async move { serve_vision(double, uri).await }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, server)
    }

    /// Builds a downloader over `origin` on `clock` with a fresh cache.
    fn vision_at(
        cache: &Path,
        origin: &str,
        clock: Arc<ManualClock>,
        concurrency: usize,
    ) -> BinanceVision {
        BinanceVision::with_settings(
            cache.to_path_buf(),
            BinanceVisionSettings {
                base_url: origin.to_owned(),
                max_concurrency: concurrency,
                clock,
                ..BinanceVisionSettings::default()
            },
        )
        .unwrap()
    }

    /// Builds a downloader with default settings over `origin`.
    fn default_vision(cache: &Path, origin: &str) -> BinanceVision {
        BinanceVision::with_settings(
            cache.to_path_buf(),
            BinanceVisionSettings {
                base_url: origin.to_owned(),
                ..BinanceVisionSettings::default()
            },
        )
        .unwrap()
    }

    /// `is_buyer_maker=true` is a SELL aggressor; ids and times kept.
    #[test]
    fn parses_header_rows_with_buyer_maker_semantics() {
        let trades = parse_rows(CSV.as_bytes(), 5).unwrap();
        assert_eq!(trades.len(), 40);
        let first = &trades[0];
        assert_eq!(first.trade_id, "51387216");
        assert_eq!(first.ts_ms, 1_795_219_200_379);
        assert_eq!(first.price, Decimal::from_str_exact("5841.1").unwrap());
        assert_eq!(first.quantity, Decimal::from_str_exact("0.013").unwrap());
        assert_eq!(first.side, AggressorSide::Buy);
        assert_eq!(trades[3].side, AggressorSide::Sell);
        assert!(
            trades
                .iter()
                .all(|trade| trade.aggregated && trade.received_at_ms == 5)
        );
    }

    /// Old header-less files parse positionally; microseconds are scaled.
    #[test]
    fn parses_headerless_rows_and_scales_microseconds() {
        let lines =
            "7,100.5,2,10,11,1795219200379123,True\n\n8,100.6,1,12,12,1795219200380,FALSE\n";
        let trades = parse_rows(lines.as_bytes(), 0).unwrap();
        assert_eq!(
            trades.iter().map(|trade| trade.ts_ms).collect::<Vec<_>>(),
            [1_795_219_200_379, 1_795_219_200_380]
        );
        assert_eq!(
            trades.iter().map(|trade| trade.side).collect::<Vec<_>>(),
            [AggressorSide::Sell, AggressorSide::Buy]
        );
    }

    /// Unexpected headers, short rows and bad flags fail.
    #[test]
    fn rejects_malformed_rows() {
        for lines in [
            "agg_trade_id,price,quantity\n",
            "1,2,3\n",
            "1,2,3,4,5,6,maybe\n",
        ] {
            assert!(parse_rows(lines.as_bytes(), 0).is_err(), "{lines}");
        }
    }

    /// The digest is the first token; malformed files fail.
    #[test]
    fn parses_checksum_digests() {
        assert_eq!(
            parse_checksum(CHECKSUM).unwrap(),
            "86964c96459ba7aa9d66ea7d852555d5f1f75463a26df9ee83eb1cde61bdb4c9"
        );
        for bad in ["", "nothex  name", &"ab".repeat(31)] {
            assert!(parse_checksum(bad).is_err(), "{bad}");
        }
    }

    /// Archive aggregates equal bars built from the same trades, and the
    /// volumes sum exactly.
    #[test]
    fn folds_the_day_like_the_live_builder() {
        let instrument = btc_dom();
        let trades = parse_rows(CSV.as_bytes(), 9).unwrap();
        let traded: Decimal = trades.iter().map(|trade| trade.quantity).sum();
        let bought: Decimal = trades
            .iter()
            .filter(|trade| trade.side == AggressorSide::Buy)
            .map(|trade| trade.quantity)
            .sum();
        let start = day_start_ms(day());
        let coverage = TradeCoverage {
            trades,
            from_ms: start,
            to_ms: start + DAY_MS,
        };
        let (bars, window) = archivable_seconds(&coverage, &instrument, SOURCE, 9);
        assert_eq!(window, Some((start, start + DAY_MS)));
        let labels = BarLabels {
            source: SOURCE,
            feed_state: FeedState::Live,
            buy_volume_method: None,
        };
        let expected: Vec<Candle> =
            bars_from_coverage(&coverage, &instrument, Timeframe::Second, labels, 9)
                .into_iter()
                .filter(archivable)
                .collect();
        assert_eq!(
            bars.iter()
                .map(|bar| (bar.start_ms, bar.close, bar.base_volume))
                .collect::<Vec<_>>(),
            expected
                .iter()
                .map(|bar| (bar.start_ms, bar.close, bar.base_volume))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            bars.iter().map(|bar| bar.base_volume).sum::<Decimal>(),
            traded
        );
        assert_eq!(
            bars.iter()
                .map(|bar| bar.taker_buy_base_volume.unwrap_or_default())
                .sum::<Decimal>(),
            bought
        );
        assert!(
            bars.iter().all(|bar| bar.source == SOURCE
                && bar.is_final
                && bar.timeframe == Timeframe::Second)
        );
    }

    /// Day boundaries and file names follow the archive layout.
    #[test]
    fn dates_and_names_follow_the_archive_layout() {
        assert_eq!(day_start_ms(day()), 1_795_219_200_000);
        assert_eq!(utc_day(1_795_219_200_000 - 1), minus_days(day(), 1));
        assert_eq!(
            file_name("BTCUSDT", day()),
            "BTCUSDT-aggTrades-2026-11-21.zip"
        );
    }

    /// A verified day is downloaded once, cached and archived.
    #[tokio::test]
    async fn downloads_verified_day_once_and_imports_it() {
        let cache = cache_dir("download");
        let payload = zip_bytes(CSV, MEMBER);
        let double = Arc::new(Mutex::new(DoubleState {
            checksum: checksum_body(&payload),
            zip: payload.clone(),
            ..DoubleState::default()
        }));
        let (origin, server) = spawn_vision(Arc::clone(&double)).await;
        let vision = vision_at(&cache, &origin, Arc::new(ManualClock(AtomicU64::new(0))), 2);
        let first = vision
            .daily_zip("BTCDOMUSDT", day())
            .await
            .unwrap()
            .unwrap();
        let again = vision
            .daily_zip("BTCDOMUSDT", day())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first, again);
        assert_eq!(first, vision.cached_path("BTCDOMUSDT", day()));
        assert_eq!(std::fs::read(&first).unwrap(), payload);
        assert_eq!(double.lock().unwrap().zip_calls, 1);
        let imported = vision.import_day(&btc_dom(), day(), 1).await.unwrap();
        assert!(imported.imported);
        assert_eq!(
            imported.coverage,
            Some((day_start_ms(day()), day_start_ms(day()) + DAY_MS))
        );
        assert!(!imported.seconds.is_empty());
        server.abort();
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// A corrupted download or an unreadable checksum fails and leaves no
    /// cached file or partial download.
    #[tokio::test]
    async fn rejects_checksum_mismatch_and_leaves_no_cache() {
        let cache = cache_dir("mismatch");
        let payload = zip_bytes(CSV, MEMBER);
        let double = Arc::new(Mutex::new(DoubleState {
            checksum: checksum_body(&payload),
            zip: [payload.clone(), b"x".to_vec()].concat(),
            ..DoubleState::default()
        }));
        let (origin, server) = spawn_vision(Arc::clone(&double)).await;
        let vision = vision_at(&cache, &origin, Arc::new(ManualClock(AtomicU64::new(0))), 2);
        assert!(matches!(
            vision.daily_zip("BTCDOMUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        double.lock().unwrap().checksum = "garbage".to_owned();
        assert!(matches!(
            vision.daily_zip("BTCDOMUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        assert!(!vision.cached_path("BTCDOMUSDT", day()).exists());
        assert!(part_files(&cache).is_empty());
        server.abort();
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// Today's file does not exist yet: `None`, remembered for a while.
    #[tokio::test]
    async fn unpublished_day_is_not_rerequested() {
        let cache = cache_dir("unpublished");
        let clock = Arc::new(ManualClock(AtomicU64::new(100_000)));
        let double = Arc::new(Mutex::new(DoubleState {
            checksum_status: Some(404),
            ..DoubleState::default()
        }));
        let (origin, server) = spawn_vision(Arc::clone(&double)).await;
        let vision = vision_at(&cache, &origin, Arc::clone(&clock), 2);
        assert!(
            vision
                .daily_zip("BTCDOMUSDT", day())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            vision
                .daily_zip("BTCDOMUSDT", day())
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(double.lock().unwrap().checksum_calls, 1);
        // After the retry window the day is requested again; now the
        // checksum exists but the zip does not.
        clock.0.store(100_000 + 3_600_000, Ordering::SeqCst);
        double.lock().unwrap().checksum_status = None;
        double.lock().unwrap().checksum = checksum_body(b"payload");
        double.lock().unwrap().zip_status = Some(404);
        assert!(
            vision
                .daily_zip("BTCDOMUSDT", day())
                .await
                .unwrap()
                .is_none()
        );
        let imported = vision.import_day(&btc_dom(), day(), 0).await.unwrap();
        assert!(!imported.imported);
        server.abort();
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// HTTP and transport failures map to Unavailable, leaving no partial
    /// download.
    #[tokio::test]
    async fn transport_failures_are_unavailable() {
        let cache = cache_dir("transport");
        let payload = zip_bytes(CSV, MEMBER);
        let double = Arc::new(Mutex::new(DoubleState {
            checksum: checksum_body(&payload),
            ..DoubleState::default()
        }));
        let (origin, server) = spawn_vision(Arc::clone(&double)).await;
        let vision = vision_at(&cache, &origin, Arc::new(ManualClock(AtomicU64::new(0))), 2);
        double.lock().unwrap().checksum_status = Some(500);
        assert!(matches!(
            vision.daily_zip("BTCDOMUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        double.lock().unwrap().checksum_status = None;
        double.lock().unwrap().zip_status = Some(500);
        assert!(matches!(
            vision.daily_zip("BTCDOMUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        assert!(part_files(&cache).is_empty());
        server.abort();
        // A refused connection fails the same way.
        let refused = vision_at(
            &cache,
            "http://127.0.0.1:9",
            Arc::new(ManualClock(AtomicU64::new(0))),
            2,
        );
        assert!(matches!(
            refused.daily_zip("BTCDOMUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        assert!(part_files(&cache).is_empty());
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// A cached file that fails to parse is deleted and reported.
    #[tokio::test]
    async fn unreadable_archive_is_discarded() {
        let cache = cache_dir("unreadable");
        let vision = default_vision(&cache, "http://127.0.0.1:9");
        let target = vision.cached_path("BTCDOMUSDT", day());
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, zip_bytes("1,2,3\n", MEMBER)).unwrap();
        assert!(matches!(
            vision.import_day(&btc_dom(), day(), 0).await,
            Err(MarketError::Unavailable)
        ));
        assert!(!target.exists());
        std::fs::write(&target, zip_bytes("x", "a.txt")).unwrap();
        assert!(matches!(
            vision.import_day(&btc_dom(), day(), 0).await,
            Err(MarketError::Unavailable)
        ));
        assert!(!target.exists());
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// A row outside the file's day fails the import.
    #[tokio::test]
    async fn rejects_trades_of_another_day() {
        let cache = cache_dir("foreign-day");
        let vision = default_vision(&cache, "http://127.0.0.1:9");
        let target = vision.cached_path("BTCDOMUSDT", day());
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(
            &target,
            zip_bytes("1,10,1,1,1,1795305600000,false\n", MEMBER),
        )
        .unwrap();
        assert!(matches!(
            vision.import_day(&btc_dom(), day(), 0).await,
            Err(MarketError::Unavailable)
        ));
        assert!(!target.exists());
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// At most `max_concurrency` downloads run; one per day at a time.
    #[tokio::test]
    async fn downloads_are_bounded_and_deduplicated() {
        let cache = cache_dir("bounded");
        let payload = zip_bytes(CSV, MEMBER);
        let double = Arc::new(Mutex::new(DoubleState {
            checksum: checksum_body(&payload),
            zip: payload,
            slow_checksum: true,
            ..DoubleState::default()
        }));
        let (origin, server) = spawn_vision(Arc::clone(&double)).await;
        let vision = vision_at(&cache, &origin, Arc::new(ManualClock(AtomicU64::new(0))), 2);
        let days: Vec<Date> = (0..5).map(|offset| minus_days(day(), offset)).collect();
        let mut calls = Vec::new();
        for value in days.iter().chain([&days[0]]) {
            calls.push(vision.daily_zip("BTCDOMUSDT", *value));
        }
        for path in futures_util::future::join_all(calls).await {
            assert!(path.unwrap().is_some());
        }
        {
            let state = double.lock().unwrap();
            assert_eq!(state.peak, 2);
            assert_eq!(state.zip_calls, 5);
        }
        server.abort();
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// Retention removes cached files of days wholly before the cut-off.
    #[tokio::test]
    async fn prunes_cached_days_before_the_cutoff() {
        let cache = cache_dir("prune");
        let vision = default_vision(&cache, "http://127.0.0.1:9");
        assert_eq!(vision.prune(0).await, 0);
        for offset in [0, 1] {
            let value = minus_days(day(), offset);
            let path = vision.cached_path("BTCDOMUSDT", value);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"z").unwrap();
        }
        std::fs::write(
            cache
                .join("BTCDOMUSDT")
                .join("BTCDOMUSDT-aggTrades-bad.zip"),
            b"",
        )
        .unwrap();
        assert_eq!(vision.prune(day_start_ms(day())).await, 1);
        assert!(vision.cached_path("BTCDOMUSDT", day()).exists());
        assert!(
            !vision
                .cached_path("BTCDOMUSDT", minus_days(day(), 1))
                .exists()
        );
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// The trait reports the venue, note and UTC day math.
    #[test]
    fn reports_venue_and_day_bounds() {
        let cache = cache_dir("surface");
        let vision = default_vision(&cache, "http://127.0.0.1:9");
        assert_eq!(vision.venue(), Venue::Binance);
        assert!(!vision.note().is_empty());
        assert_eq!(vision.day_of(1_795_219_200_000), day());
        assert_eq!(vision.day_of(1_795_219_199_999), minus_days(day(), 1));
        assert_eq!(
            vision.day_bounds(day()),
            (1_795_219_200_000, 1_795_219_200_000 + DAY_MS)
        );
        assert_eq!(vision.url("BTCDOMUSDT", day()), {
            let mut origin = "http://127.0.0.1:9".to_owned();
            origin.push_str(
                "/data/futures/um/daily/aggTrades/BTCDOMUSDT/BTCDOMUSDT-aggTrades-2026-11-21.zip",
            );
            origin
        });
        let _ = std::fs::remove_dir_all(&cache);
    }
}
