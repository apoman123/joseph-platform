// SPDX-License-Identifier: MIT
//! Bitget public trade archive (www.bitget.com/data-download), USDT-M.
//!
//! Bitget publishes every USDT-M futures trade as free downloads that need
//! no login, cookie or API key (verified live 2026-11-23):
//!
//! * the official download page lists a day's files with `POST
//!   https://www.bitget.com/v1/statistics/public/download/getPublicDataV2`
//!   and `{"displaySymbol": [SYMBOL], "businessLine": 2, "businessType": 2,
//!   "dateType": 1, "beginTimeStr": day, "endTimeStr": day}` (futures,
//!   trades, daily). The endpoint is the page's own, not part of Bitget's
//!   API documentation; it answers HTTP 429 after a few quick calls, so
//!   calls are spaced, and it may list a file twice;
//! * a day is split into numbered zip parts on `img.bitgetimg.com` (one
//!   for a quiet contract, 40 for BTCUSDT on 2026-11-21), each holding one
//!   CSV `trade_id,timestamp,price,side,volume(quote),size(base)`. Days are
//!   cut at 00:00 UTC+8 and appear about a day later;
//! * rows equal `fills-history` rows of the same trade id (same taker
//!   `side`, lowercase, and base-coin `size`); timestamps are truncated to
//!   whole seconds, which keeps 1s buckets exact, and trades of one second
//!   follow trade-id order;
//! * no checksum is published (`.CHECKSUM` returns 403). Zip CRCs catch
//!   corrupted bytes, and a day is accepted only if its trades fold to
//!   exactly Bitget's own UTC+8 `1D` kline: high, low, close, base and
//!   quote volume (the kline opens at the previous close, so its open is
//!   not compared). A missing or truncated part fails that check and
//!   nothing is covered.
//!
//! Parts are cached per day; concurrency is bounded and a day that is not
//! listed yet is not re-requested for 30 minutes.
//!
//! Deviations from the Python service (frozen Rust contracts):
//!
//! * [`DayArchive::import_day`] returns the folded day ([`DayImport`])
//!   instead of writing through a sink; the engine's recorder persists.
//! * Archive bars carry the venue's `.trades` source label: the [`Source`]
//!   contract accepts only `{origin}.{transport}` labels, so Python's
//!   `bitget.trades.archive` has no counterpart here.
//! * The list-spacing clock and sleep are an injected [`Clock`] plus a
//!   configurable interval (Python injects `time.monotonic` and `sleep`);
//!   the list and kline URLs are constructor seams so tests can serve
//!   doubles (Python mocks them with respx).

use crate::{
    day_archive::{DayArchive, DayImport},
    normalize::{exact_decimal, number_decimal},
};
use futures_util::future::BoxFuture;
use jiff::{
    Timestamp,
    civil::Date,
    tz::{Offset, TimeZone},
};
use joseph_contracts::{Instrument, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError, Span,
    recorded::{archivable_seconds, volumes_agree},
    trades::{AggressorSide, Trade, TradeCoverage},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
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

/// The page's own file-list endpoint (not part of Bitget's API docs).
pub const LIST_URL: &str = "https://www.bitget.com/v1/statistics/public/download/getPublicDataV2";
/// Bitget's public mix market history endpoint, serving the `1D` klines.
pub const KLINE_URL: &str = "https://api.bitget.com/api/v2/mix/market/history-candles";
/// The only host trusted for part downloads.
pub const FILE_HOST: &str = "img.bitgetimg.com";
/// One day in milliseconds.
pub const DAY_MS: u64 = 86_400_000;
/// The archive day boundary: 00:00 UTC+8.
const UTC8: TimeZone = TimeZone::fixed(Offset::constant(8));
/// Source label of the archive's bars (Python: `bitget.trades.archive`,
/// which the frozen `Source` contract cannot express).
const SOURCE: Source = Source::new(Venue::Bitget, Transport::Trades);
/// Columns read of a part CSV; quote volume is recomputed from price and
/// size, so the published `volume(quote)` column is ignored.
const COLUMNS: [&str; 5] = ["trade_id", "timestamp", "price", "side", "size(base)"];
/// Name of the manifest marking a day completely downloaded.
const MANIFEST: &str = "parts.json";
/// Milliseconds before a day that was not listed yet is listed again.
const MISSING_RETRY_MS: u64 = 1_800_000;
/// Capability note describing the archive.
const NOTE: &str = "Older seconds history is imported from Bitget's public trade archive (www.bitget.com/data-download, no key; days cut at 00:00 UTC+8, about a day late). No checksum is published, so a day is used only when its trades fold exactly to Bitget's own 1D kline.";
/// Generic client name sent to the archive hosts.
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

/// Totals a day's trades must reproduce (Bitget's UTC+8 `1D` kline).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayTotals {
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
}

/// Returns the `[start, end)` of a Bitget (UTC+8) day.
///
/// Args:
///     day: Date in UTC+8.
///
/// Returns:
///     Epoch milliseconds; days outside the representable range clamp to
///     zero (the archive starts in 2019).
pub fn day_bounds(day: Date) -> Span {
    let start = day_start_ms(day);
    (start, start + DAY_MS)
}

/// Returns 00:00 UTC+8 of `day` in epoch milliseconds.
fn day_start_ms(day: Date) -> u64 {
    let Ok(zoned) = day.to_zoned(UTC8) else {
        return 0;
    };
    u64::try_from(zoned.timestamp().as_millisecond()).unwrap_or(0)
}

/// Returns the Bitget (UTC+8) day containing a time.
///
/// Args:
///     ts_ms: Epoch milliseconds.
///
/// Returns:
///     Date in UTC+8; values outside the representable range clamp to
///     their edge.
pub fn day_of(ts_ms: u64) -> Date {
    let Ok(ms) = i64::try_from(ts_ms) else {
        return Date::MAX;
    };
    Timestamp::from_millisecond(ms)
        .map(|time| time.to_zoned(UTC8).date())
        .unwrap_or(Date::MAX)
}

/// Returns the part number of an archive file name ending in `_NNN.zip`.
///
/// Args:
///     url: File URL or name ending in `_NNN.zip`.
///
/// Returns:
///     Part number.
///
/// Returns Unavailable if the name has no part number.
pub fn part_number(url: &str) -> Result<u64, MarketError> {
    let invalid = || MarketError::Unavailable;
    let Some(stem) = url.strip_suffix(".zip") else {
        return Err(invalid());
    };
    let Some(sep) = stem.rfind('_') else {
        return Err(invalid());
    };
    let digits = &stem[sep + 1..];
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    digits.parse().map_err(|_| invalid())
}

/// Parses archive CSV lines (with header) into trades.
///
/// Every part repeats the header, so each file is parsed on its own; the
/// `side` column is the taker side and quote volume is recomputed from
/// price and size at verification, never read from the row.
///
/// Args:
///     lines: CSV text of one part.
///     received_ms: Receipt time stamped on the trades, epoch milliseconds.
///
/// Returns:
///     Trades in file order.
///
/// Returns Unavailable on a missing column or a malformed row.
pub fn parse_rows(lines: impl Read, received_ms: u64) -> Result<Vec<Trade>, MarketError> {
    let invalid = || MarketError::Unavailable;
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(lines);
    let Some(header) = reader.records().next().transpose().map_err(|_| invalid())? else {
        return Err(invalid());
    };
    let mut index = [usize::MAX; COLUMNS.len()];
    for (position, name) in header.iter().enumerate() {
        if let Some(column) = COLUMNS.iter().position(|wanted| *wanted == name) {
            index[column] = position;
        }
    }
    if index.contains(&usize::MAX) {
        return Err(invalid());
    }
    let mut trades = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|_| invalid())?;
        let row: Vec<&str> = record.iter().collect();
        let side = match row
            .get(index[3])
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("buy") => AggressorSide::Buy,
            Some("sell") => AggressorSide::Sell,
            _ => return Err(invalid()),
        };
        let ts_ms = row
            .get(index[1])
            .copied()
            .map(str::trim)
            .and_then(|text| text.parse::<u64>().ok())
            .ok_or_else(invalid)?;
        let price = row
            .get(index[2])
            .copied()
            .map(str::trim)
            .map(exact_decimal)
            .transpose()?
            .ok_or_else(invalid)?;
        let size = row
            .get(index[4])
            .copied()
            .map(str::trim)
            .map(exact_decimal)
            .transpose()?
            .ok_or_else(invalid)?;
        let trade_id = row
            .get(index[0])
            .copied()
            .map(str::to_owned)
            .ok_or_else(invalid)?;
        trades.push(Trade {
            trade_id,
            ts_ms,
            received_at_ms: received_ms,
            price,
            quantity: size,
            quote_quantity: None,
            side,
            aggregated: false,
        });
    }
    Ok(trades)
}

/// Folds trades into the totals a `1D` kline publishes.
///
/// The close is the price of the trade with the greatest `(timestamp,
/// trade id)` key, not the last row: rows of one second follow trade-id
/// order, but parts may interleave. Quote volume is recomputed from price
/// and size.
///
/// Args:
///     trades: Trades of one day (any order).
///
/// Returns:
///     Totals, or `None` without trades.
///
/// Returns Unavailable when a trade ID is not numeric.
pub fn totals(trades: &[Trade]) -> Result<Option<DayTotals>, MarketError> {
    let mut high: Option<Decimal> = None;
    let mut low: Option<Decimal> = None;
    let mut last: Option<(u64, u128, Decimal)> = None;
    let mut volume = Decimal::ZERO;
    let mut quote = Decimal::ZERO;
    for trade in trades {
        let price = trade.price;
        high = Some(high.map_or(price, |best| best.max(price)));
        low = Some(low.map_or(price, |best| best.min(price)));
        let id: u128 = trade
            .trade_id
            .parse()
            .map_err(|_| MarketError::Unavailable)?;
        if last.is_none_or(|(last_ts, last_id, _)| (trade.ts_ms, id) > (last_ts, last_id)) {
            last = Some((trade.ts_ms, id, price));
        }
        volume += trade.quantity;
        quote += price * trade.quantity;
    }
    let (Some(high), Some(low), Some((_, _, close))) = (high, low, last) else {
        return Ok(None);
    };
    Ok(Some(DayTotals {
        high,
        low,
        close,
        base_volume: volume,
        quote_volume: quote,
    }))
}

/// Checks that a day's trades reproduce its kline.
///
/// High, low, close and base volume must be equal; quote volume may differ
/// by the kline's rounding ([`VOLUME_TOLERANCE`]). The open is not
/// compared: the kline opens at the previous day's close.
///
/// Args:
///     found: Totals of the archived trades.
///     expected: The `1D` kline.
///
/// Returns:
///     True when they agree.
pub fn matches(found: Option<&DayTotals>, expected: &DayTotals) -> bool {
    let Some(found) = found else {
        return false;
    };
    found.high == expected.high
        && found.low == expected.low
        && found.close == expected.close
        && found.base_volume == expected.base_volume
        && volumes_agree(found.quote_volume, expected.quote_volume)
}

/// Parses a JSON number or decimal string `value` exactly, as Python's
/// `decimals.to_decimal` does for the kline rows.
fn value_decimal(value: Option<&Value>) -> Result<Decimal, MarketError> {
    match value {
        Some(Value::Number(number)) => number_decimal(number),
        Some(Value::String(text)) => exact_decimal(text.trim()),
        _ => Err(MarketError::Unavailable),
    }
}

/// Returns the epoch milliseconds of a listing `dateTime` or kline row
/// timestamp, which Bitget sends as a number or text.
fn epoch_value(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    }
}

/// Returns how long a list call must wait before the next: the spacing
/// interval less the time since the last call, zero without a previous
/// call.
fn spacing_wait(last: Option<u64>, now: u64, interval: Duration) -> Duration {
    let Some(last) = last else {
        return Duration::ZERO;
    };
    interval.saturating_sub(Duration::from_millis(now.saturating_sub(last)))
}

/// Returns the file name of a part URL (its path's last segment).
fn part_name(url: &str) -> Option<String> {
    let path = reqwest::Url::parse(url).ok()?.path().to_string();
    path.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// Returns the parts of a completely downloaded day, or `None` when the
/// day has no manifest.
async fn read_manifest(folder: &Path) -> Result<Option<Vec<PathBuf>>, MarketError> {
    let Ok(text) = tokio::fs::read_to_string(folder.join(MANIFEST)).await else {
        return Ok(None);
    };
    let names: Vec<String> = serde_json::from_str(&text).map_err(|_| MarketError::Unavailable)?;
    Ok(Some(names.iter().map(|name| folder.join(name)).collect()))
}

/// Marks a day as completely downloaded.
async fn write_manifest(folder: &Path, names: &[String]) -> Result<(), MarketError> {
    let text = serde_json::to_string(names).map_err(|_| MarketError::Unavailable)?;
    tokio::fs::write(folder.join(MANIFEST), text)
        .await
        .map_err(|_| MarketError::Unavailable)
}

/// Reads one part: opens its single CSV and parses the trades.
fn read_part(path: &Path, received_ms: u64) -> Result<Vec<Trade>, MarketError> {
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
    parse_rows(std::io::BufReader::new(entry), received_ms)
}

/// Tuning knobs of [`BitgetArchive`]; the defaults mirror the Python service.
pub struct BitgetArchiveSettings {
    /// File-list endpoint; tests point it at a double.
    pub list_url: String,
    /// 1D kline endpoint; tests point it at a double.
    pub kline_url: String,
    /// Scheme trusted for part files (Python: `https`).
    pub file_scheme: String,
    /// Host trusted for part files (Python: `img.bitgetimg.com`).
    pub file_host: String,
    /// Time between file-list calls, which the endpoint rate-limits.
    pub list_interval: Duration,
    /// Concurrent day downloads (at least 1).
    pub max_concurrency: usize,
    /// Per-request timeout of the client built here.
    pub timeout: Duration,
    /// Clock of the missing-day window and the list spacing (Python:
    /// `time.monotonic`).
    pub clock: Arc<dyn Clock>,
}

impl Default for BitgetArchiveSettings {
    /// Uses the production endpoints, the Bitget file host, 1.5 s list
    /// spacing, two downloads, a 120 s timeout and the wall clock.
    fn default() -> Self {
        Self {
            list_url: LIST_URL.to_owned(),
            kline_url: KLINE_URL.to_owned(),
            file_scheme: "https".to_owned(),
            file_host: FILE_HOST.to_owned(),
            list_interval: Duration::from_millis(1_500),
            max_concurrency: 2,
            timeout: Duration::from_secs(120),
            clock: Arc::new(SystemClock),
        }
    }
}

/// Downloads serialized per (symbol, day), so concurrent calls fetch once.
type DayLocks = Mutex<HashMap<(String, Date), Arc<AsyncMutex<()>>>>;

/// Downloads, verifies and archives Bitget's daily trade files.
pub struct BitgetArchive {
    cache_dir: PathBuf,
    http: reqwest::Client,
    list_url: String,
    kline_url: String,
    file_scheme: String,
    file_host: String,
    list_interval: Duration,
    downloads: Arc<Semaphore>,
    list_lock: AsyncMutex<()>,
    last_list: Mutex<Option<u64>>,
    locks: DayLocks,
    missing: Mutex<HashMap<(String, Date), u64>>,
    clock: Arc<dyn Clock>,
}

impl BitgetArchive {
    /// Builds the archive caching downloaded parts under `cache_dir` with
    /// the default [`BitgetArchiveSettings`]. Returns Unavailable if the
    /// HTTP client cannot initialize.
    ///
    /// Args:
    ///     cache_dir: Cache directory of downloaded parts (created on demand).
    pub fn new(cache_dir: impl Into<PathBuf>) -> Result<Self, MarketError> {
        Self::with_settings(cache_dir, BitgetArchiveSettings::default())
    }

    /// Builds the archive with `settings`. Returns Unavailable if the HTTP
    /// client cannot initialize.
    ///
    /// Args:
    ///     cache_dir: Cache directory of downloaded parts (created on demand).
    ///     settings: Tuning knobs; see [`BitgetArchiveSettings`].
    pub fn with_settings(
        cache_dir: impl Into<PathBuf>,
        settings: BitgetArchiveSettings,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            cache_dir: cache_dir.into(),
            http: reqwest::Client::builder()
                .timeout(settings.timeout)
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(USER_AGENT)
                .build()
                .map_err(|_| MarketError::Unavailable)?,
            list_url: settings.list_url,
            kline_url: settings.kline_url,
            file_scheme: settings.file_scheme,
            file_host: settings.file_host,
            list_interval: settings.list_interval,
            downloads: Arc::new(Semaphore::new(settings.max_concurrency.max(1))),
            list_lock: AsyncMutex::new(()),
            last_list: Mutex::new(None),
            locks: Mutex::new(HashMap::new()),
            missing: Mutex::new(HashMap::new()),
            clock: settings.clock,
        })
    }

    /// Returns the cache directory of one day.
    ///
    /// Args:
    ///     symbol: Bitget symbol.
    ///     day: UTC+8 date.
    ///
    /// Returns:
    ///     Path (may not exist yet).
    pub fn day_dir(&self, symbol: &str, day: Date) -> PathBuf {
        self.cache_dir.join(symbol).join(day.to_string())
    }

    /// Lists the part URLs of a day, ordered by part number; `None` when
    /// the day is not listed (yet).
    ///
    /// The endpoint may list a file twice; duplicates collapse and entries
    /// of another day are skipped. Only the trusted scheme and host are
    /// accepted for downloads.
    ///
    /// Args:
    ///     symbol: Bitget symbol.
    ///     day: UTC+8 date.
    ///
    /// Returns:
    ///     URLs, or `None` when the day is not listed.
    ///
    /// Returns RateLimited on HTTP 429 and Unavailable on other failures
    /// or unexpected files.
    pub async fn list_parts(
        &self,
        symbol: &str,
        day: Date,
    ) -> Result<Option<Vec<String>>, MarketError> {
        let payload = self.post_list(symbol, day).await?;
        let accepted = match payload.get("code") {
            Some(Value::String(text)) => text == "200",
            Some(Value::Number(number)) => number.as_i64() == Some(200),
            _ => false,
        };
        if !accepted {
            return Err(MarketError::Unavailable);
        }
        let start = day_bounds(day).0;
        // A set, because the endpoint may list a file twice.
        let mut urls: Vec<String> = Vec::new();
        let rows = payload.get("data").and_then(Value::as_array);
        for entry in rows.into_iter().flatten() {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            let date_time = entry.get("dateTime").and_then(Value::as_i64).unwrap_or(-1);
            if date_time != start as i64 {
                continue;
            }
            let Some(file_url) = entry.get("fileUrl").and_then(Value::as_str) else {
                return Err(MarketError::Unavailable);
            };
            let url = reqwest::Url::parse(file_url).map_err(|_| MarketError::Unavailable)?;
            // Only Bitget's file host is trusted for downloads.
            if url.scheme() != self.file_scheme || url.host_str() != Some(self.file_host.as_str()) {
                return Err(MarketError::Unavailable);
            }
            let url = url.to_string();
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
        let mut numbered: Vec<(u64, String)> = Vec::with_capacity(urls.len());
        for url in &urls {
            numbered.push((part_number(url)?, url.clone()));
        }
        numbered.sort_by_key(|(part, _)| *part);
        Ok(if numbered.is_empty() {
            None
        } else {
            Some(numbered.into_iter().map(|(_, url)| url).collect())
        })
    }

    /// Returns a day's cached parts, downloading them once; `None` when
    /// the day is not listed (a day found unlisted is not listed again for
    /// 30 minutes).
    ///
    /// Args:
    ///     symbol: Bitget symbol.
    ///     day: UTC+8 date.
    ///
    /// Returns:
    ///     Part files in order, or `None` when the day is not listed (yet).
    ///
    /// Returns Unavailable on list or download failures (a partly written
    /// part is removed after a transport error).
    pub async fn day_files(
        &self,
        symbol: &str,
        day: Date,
    ) -> Result<Option<Vec<PathBuf>>, MarketError> {
        let key = (symbol.to_owned(), day);
        let lock = self.day_lock(symbol, day);
        let _guard = lock.lock().await;
        let folder = self.day_dir(symbol, day);
        if let Some(cached) = read_manifest(&folder).await? {
            return Ok(Some(cached));
        }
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
        let Some(urls) = self.list_parts(symbol, day).await? else {
            self.remember_missing(&key);
            return Ok(None);
        };
        tokio::fs::create_dir_all(&folder)
            .await
            .map_err(|_| MarketError::Unavailable)?;
        let names: Vec<String> = urls
            .iter()
            .map(|url| part_name(url).ok_or(MarketError::Unavailable))
            .collect::<Result<Vec<_>, _>>()?;
        for (url, name) in urls.iter().zip(&names) {
            self.download(url, &folder.join(name)).await?;
        }
        write_manifest(&folder, &names).await?;
        self.forget_missing(&key);
        Ok(Some(names.iter().map(|name| folder.join(name)).collect()))
    }

    /// Fetches Bitget's UTC+8 `1D` kline of a day: the totals the day's
    /// trades must reproduce.
    ///
    /// Args:
    ///     symbol: Bitget symbol.
    ///     day: UTC+8 date.
    ///
    /// Returns:
    ///     Totals the day's trades must reproduce.
    ///
    /// Returns Unavailable when no kline can be fetched or read, or when
    /// none of the day exists.
    pub async fn expected_totals(&self, symbol: &str, day: Date) -> Result<DayTotals, MarketError> {
        let (start, end) = day_bounds(day);
        let end_text = end.to_string();
        let query = [
            ("symbol", symbol),
            ("productType", "USDT-FUTURES"),
            // `1D` (not `1Dutc`) bars span UTC+8 days, as the archive's do.
            ("granularity", "1D"),
            ("endTime", end_text.as_str()),
            ("limit", "2"),
        ];
        let payload: Value = self
            .http
            .get(&self.kline_url)
            .query(&query)
            .send()
            .await
            .map_err(|_| MarketError::Unavailable)?
            .json()
            .await
            .map_err(|_| MarketError::Unavailable)?;
        let rows = payload.get("data").and_then(Value::as_array);
        for row in rows.into_iter().flatten() {
            let Some(row) = row.as_array() else {
                return Err(MarketError::Unavailable);
            };
            if epoch_value(row.first()) != Some(start) {
                continue;
            }
            return Ok(DayTotals {
                high: value_decimal(row.get(2))?,
                low: value_decimal(row.get(3))?,
                close: value_decimal(row.get(4))?,
                base_volume: value_decimal(row.get(5))?,
                quote_volume: value_decimal(row.get(6))?,
            });
        }
        Err(MarketError::Unavailable)
    }

    /// Deletes a day's cached parts.
    ///
    /// Args:
    ///     symbol: Bitget symbol.
    ///     day: UTC+8 date.
    pub async fn discard(&self, symbol: &str, day: Date) {
        let folder = self.day_dir(symbol, day);
        let Ok(mut entries) = tokio::fs::read_dir(&folder).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let _ = tokio::fs::remove_file(entry.path()).await;
        }
        let _ = tokio::fs::remove_dir(&folder).await;
    }

    /// Calls the file-list endpoint, spacing calls and stamping the time
    /// even on failure (Python's `finally`).
    async fn post_list(&self, symbol: &str, day: Date) -> Result<Value, MarketError> {
        let response = {
            let _guard = self.list_lock.lock().await;
            let now = self.clock.now_ms();
            let last = *self
                .last_list
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let wait = spacing_wait(last, now, self.list_interval);
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            let body = json!({
                "displaySymbol": [symbol],
                "businessLine": 2,
                "businessType": 2,
                "dateType": 1,
                "beginTimeStr": day.to_string(),
                "endTimeStr": day.to_string(),
            });
            let sent = self.http.post(&self.list_url).json(&body).send().await;
            *self
                .last_list
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(self.clock.now_ms());
            sent.map_err(|_| MarketError::Unavailable)?
        };
        // Status and body checks run outside the spacing lock, as Python's.
        let status = response.status().as_u16();
        if status == 429 {
            return Err(MarketError::RateLimited);
        }
        if status >= 400 {
            return Err(MarketError::Unavailable);
        }
        response.json().await.map_err(|_| MarketError::Unavailable)
    }

    /// Streams one part to disk through a `.part` file, removed on
    /// failure, then moves it into place.
    async fn download(&self, url: &str, target: &Path) -> Result<(), MarketError> {
        let part = target.with_extension("part");
        match self.stream_to(url, &part).await {
            Err(error) => {
                let _ = tokio::fs::remove_file(&part).await;
                Err(error)
            }
            Ok(()) => tokio::fs::rename(&part, target)
                .await
                .map_err(|_| MarketError::Unavailable),
        }
    }

    /// Streams `url` into `target`, failing on HTTP 400 and above.
    async fn stream_to(&self, url: &str, target: &Path) -> Result<(), MarketError> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|_| MarketError::Unavailable)?;
        if response.status().as_u16() >= 400 {
            return Err(MarketError::Unavailable);
        }
        let mut file = tokio::fs::File::create(target)
            .await
            .map_err(|_| MarketError::Unavailable)?;
        let mut response = response;
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(_) => return Err(MarketError::Unavailable),
            };
            file.write_all(&chunk)
                .await
                .map_err(|_| MarketError::Unavailable)?;
        }
        Ok(())
    }

    /// Returns the per-(symbol, day) download lock, creating it on first
    /// use, so concurrent calls for one day download once.
    fn day_lock(&self, symbol: &str, day: Date) -> Arc<AsyncMutex<()>> {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        locks.entry((symbol.to_owned(), day)).or_default().clone()
    }

    /// Remembers a day Bitget has not listed, for the retry window.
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
}

impl DayArchive for BitgetArchive {
    /// Returns the venue whose trades the archive holds.
    fn venue(&self) -> Venue {
        Venue::Bitget
    }

    /// Returns the capability note describing the archive.
    fn note(&self) -> &'static str {
        NOTE
    }

    /// Returns the archive (UTC+8) day containing a time.
    fn day_of(&self, ts_ms: u64) -> Date {
        day_of(ts_ms)
    }

    /// Returns the `[start, end)` of an archive (UTC+8) day.
    fn day_bounds(&self, day: Date) -> Span {
        day_bounds(day)
    }

    /// Archives one verified day of an instrument's trades.
    ///
    /// The day's trades are parsed on the blocking pool, verified against
    /// Bitget's `1D` kline and checked against the day's bounds, then
    /// folded into archivable 1s aggregates. A day whose files fail to
    /// parse or verify is discarded. `imported` is false when the day is
    /// not listed yet.
    fn import_day(
        &self,
        instrument: &Instrument,
        day: Date,
        received_ms: u64,
    ) -> BoxFuture<'_, Result<DayImport, MarketError>> {
        let instrument = instrument.clone();
        Box::pin(async move {
            let symbol = instrument.venue_market_id().to_owned();
            let Some(paths) = self.day_files(&symbol, day).await? else {
                return Ok(DayImport {
                    seconds: Vec::new(),
                    coverage: None,
                    imported: false,
                });
            };
            let expected = self.expected_totals(&symbol, day).await?;
            let parsed = tokio::task::spawn_blocking(move || -> Result<DayImport, MarketError> {
                let mut trades = Vec::new();
                for path in &paths {
                    // Every part repeats the CSV header, so each is parsed
                    // on its own.
                    trades.extend(read_part(path, received_ms)?);
                }
                if !matches(totals(&trades)?.as_ref(), &expected) {
                    return Err(MarketError::Unavailable);
                }
                let (start, end) = day_bounds(day);
                if trades
                    .iter()
                    .any(|trade| trade.ts_ms < start || trade.ts_ms >= end)
                {
                    return Err(MarketError::Unavailable);
                }
                let coverage = TradeCoverage {
                    trades,
                    from_ms: start,
                    to_ms: end,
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

    /// Deletes cached days entirely before a cut-off and returns the
    /// number of days deleted.
    fn prune(&self, before_ms: u64) -> BoxFuture<'_, usize> {
        Box::pin(async move {
            let mut deleted = 0;
            let Ok(mut symbols) = tokio::fs::read_dir(&self.cache_dir).await else {
                return 0;
            };
            while let Ok(Some(symbol)) = symbols.next_entry().await {
                let Ok(mut days) = tokio::fs::read_dir(symbol.path()).await else {
                    continue;
                };
                while let Ok(Some(entry)) = days.next_entry().await {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Ok(day) = name.parse::<Date>() else {
                        continue;
                    };
                    if !entry.file_type().await.is_ok_and(|kind| kind.is_dir()) {
                        continue;
                    }
                    if day_bounds(day).1 <= before_ms {
                        let symbol_name = symbol.file_name().to_string_lossy().into_owned();
                        self.discard(&symbol_name, day).await;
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
        Json, Router,
        extract::Request,
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::{get, post},
    };
    use joseph_market_core::recorded::archivable;
    use std::{
        io::Write as _,
        sync::atomic::{AtomicU64, Ordering},
    };
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    /// 2026-11-21 UTC+8, the captured day (start 16:00 UTC on 11-20).
    fn day() -> Date {
        "2026-11-21".parse().unwrap()
    }

    /// Returns `day` minus `count` days.
    fn minus_days(day: Date, count: i64) -> Date {
        day.checked_sub(jiff::Span::new().days(count)).unwrap()
    }

    /// The XTZUSDT instrument of the captures.
    fn xtz() -> Instrument {
        "bitget:perp:XTZUSDT".parse().unwrap()
    }

    /// A synthetic part mirroring the captured XTZUSDT day: the
    /// `volume(quote)` column is wrong on purpose (totals recompute quote
    /// volume from price and size), the row of the greatest timestamp is
    /// not the last one (the close follows `(timestamp, trade id)`, not
    /// file order), and the two rows of one second differ in id.
    const PART_CSV: &str = "trade_id,timestamp,price,side,volume(quote),size(base)\n\
        101,1795190416000,0.1949,buy,999,72\n\
        99,1795190454000,0.2019,sell,999,500\n\
        103,1795190486000,0.1952,buy,999,2000\n\
        102,1795190454000,0.1862,sell,999,1000\n";

    /// The kline row of the synthetic part: `[ts, open, high, low, close,
    /// base, quote]`. The open (0.1900) is never compared.
    fn kline_row() -> Value {
        json!([
            "1795190400000",
            "0.1900",
            "0.2019",
            "0.1862",
            "0.1952",
            "3572",
            "691.5828"
        ])
    }

    /// The expected totals of [`PART_CSV`].
    fn expected() -> DayTotals {
        DayTotals {
            high: Decimal::from_str_exact("0.2019").unwrap(),
            low: Decimal::from_str_exact("0.1862").unwrap(),
            close: Decimal::from_str_exact("0.1952").unwrap(),
            base_volume: Decimal::from_str_exact("3572").unwrap(),
            quote_volume: Decimal::from_str_exact("691.5828").unwrap(),
        }
    }

    /// Zips CSV text like Bitget does (stored).
    fn zip_bytes(text: &str, name: &str) -> Vec<u8> {
        let mut buffer = std::io::Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut buffer);
            writer
                .start_file(
                    name,
                    SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
                )
                .unwrap();
            writer.write_all(text.as_bytes()).unwrap();
            writer.finish().unwrap();
        }
        buffer.into_inner()
    }

    /// Returns a fresh cache directory for a test.
    fn cache_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "joseph-bitget-archive-{tag}-{}",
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

    /// Mutable state of the Bitget double.
    #[derive(Default)]
    struct DoubleState {
        /// Listing body; `None` plus `listing_status` answers that status.
        listing: Option<Value>,
        listing_raw: Option<Vec<u8>>,
        listing_status: Option<u16>,
        part: Vec<u8>,
        part_status: Option<u16>,
        kline: Option<Value>,
        kline_status: Option<u16>,
        list_calls: usize,
        part_calls: usize,
        queries: Vec<Vec<(String, String)>>,
    }

    /// The listing entry of the captured day, pointing at `origin`.
    fn listing_entry(origin: &str) -> Value {
        json!({
            "dateTime": 1_795_190_400_000u64,
            "dateTimeStr": "2026-11-21",
            "displayName": "XTZUSDT",
            "fileName": "XTZUSDT-XTZUSDT_20261121_001.zip",
            "fileUrl": format!("{origin}/online/trades/UMCBL/XTZUSDT/XTZUSDT_20261121_001.zip"),
        })
    }

    /// The listing payload of the captured day.
    fn listing(origin: &str) -> Value {
        json!({"code": "200", "data": [listing_entry(origin)], "params": []})
    }

    /// The kline payload of the captured day.
    fn kline() -> Value {
        json!({"code": "00000", "msg": "success", "data": [kline_row()]})
    }

    /// Serves the file listing, the part and the 1D kline, recording calls
    /// and queries.
    async fn serve_bitget(double: Arc<Mutex<DoubleState>>, request: Request) -> Response {
        let uri = request.uri().clone();
        let path = uri.path().to_string();
        if path.ends_with("getPublicDataV2") {
            let (listing, raw, status) = {
                let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
                state.list_calls += 1;
                (
                    state.listing.clone(),
                    state.listing_raw.clone(),
                    state.listing_status,
                )
            };
            if let Some(status) = status {
                return StatusCode::from_u16(status).unwrap().into_response();
            }
            if let Some(raw) = raw {
                return (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    raw,
                )
                    .into_response();
            }
            return match listing {
                Some(listing) => Json(listing).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            };
        }
        if path.ends_with("history-candles") {
            let (body, status) = {
                let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(query) = uri.query() {
                    state.queries.push(form_urlencoded(query));
                }
                (state.kline.clone(), state.kline_status)
            };
            if let Some(status) = status {
                return StatusCode::from_u16(status).unwrap().into_response();
            }
            return match body {
                Some(body) => Json(body).into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            };
        }
        // Part download.
        let (part, status) = {
            let mut state = double.lock().unwrap_or_else(PoisonError::into_inner);
            state.part_calls += 1;
            (state.part.clone(), state.part_status)
        };
        if let Some(status) = status {
            return StatusCode::from_u16(status).unwrap().into_response();
        }
        part.into_response()
    }

    /// Parses a query string into pairs.
    fn form_urlencoded(query: &str) -> Vec<(String, String)> {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect()
    }

    /// Starts the Bitget double on a random port; returns its origin, the
    /// shared state and the server task.
    async fn spawn_bitget(
        double: Arc<Mutex<DoubleState>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new()
            .route(
                "/v1/statistics/public/download/getPublicDataV2",
                post({
                    let double = Arc::clone(&double);
                    move |request: Request| {
                        let double = Arc::clone(&double);
                        async move { serve_bitget(double, request).await }
                    }
                }),
            )
            .route(
                "/api/v2/mix/market/history-candles",
                get({
                    let double = Arc::clone(&double);
                    move |request: Request| {
                        let double = Arc::clone(&double);
                        async move { serve_bitget(double, request).await }
                    }
                }),
            )
            .fallback({
                let double = Arc::clone(&double);
                move |request: Request| {
                    let double = Arc::clone(&double);
                    async move { serve_bitget(double, request).await }
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, server)
    }

    /// Builds an archive over `origin` with test seams: the double's
    /// hosts and scheme, no list spacing and a fixed clock.
    fn archive(cache: &Path, origin: &str, clock: Arc<ManualClock>) -> BitgetArchive {
        BitgetArchive::with_settings(
            cache.to_path_buf(),
            BitgetArchiveSettings {
                list_url: format!("{origin}/v1/statistics/public/download/getPublicDataV2"),
                kline_url: format!("{origin}/api/v2/mix/market/history-candles"),
                file_scheme: "http".to_owned(),
                file_host: "127.0.0.1".to_owned(),
                list_interval: Duration::ZERO,
                clock,
                ..BitgetArchiveSettings::default()
            },
        )
        .unwrap()
    }

    /// A day starts at 16:00 UTC the day before; parts are numbered.
    #[test]
    fn days_are_cut_at_midnight_utc8() {
        assert_eq!(
            day_bounds(day()),
            (1_795_190_400_000, 1_795_190_400_000 + DAY_MS)
        );
        assert_eq!(day_of(1_795_190_400_000), day());
        assert_eq!(day_of(1_795_190_399_999), minus_days(day(), 1));
        assert_eq!(
            part_number(
                "https://img.bitgetimg.com/online/trades/UMCBL/XTZUSDT/XTZUSDT_20261121_001.zip"
            )
            .unwrap(),
            1
        );
        assert!(part_number("x.zip").is_err());
    }

    /// The list spacing waits out the interval since the last call.
    #[test]
    fn spacing_waits_out_the_interval() {
        assert_eq!(
            spacing_wait(None, 10_000, Duration::from_millis(1_500)),
            Duration::ZERO
        );
        assert_eq!(
            spacing_wait(Some(10_000), 10_000, Duration::from_millis(1_500)),
            Duration::from_millis(1_500)
        );
        assert_eq!(
            spacing_wait(Some(10_000), 12_000, Duration::from_millis(1_500)),
            Duration::ZERO
        );
    }

    /// The synthetic part's trades fold to exactly its kline totals; the
    /// close follows the greatest `(timestamp, trade id)`, not the file
    /// order, and quote volume is recomputed from price and size.
    #[test]
    fn part_folds_to_the_daily_kline() {
        let trades = parse_rows(PART_CSV.as_bytes(), 3).unwrap();
        assert_eq!(trades.len(), 4);
        assert_eq!(trades[0].trade_id, "101");
        assert_eq!(trades[0].ts_ms, 1_795_190_416_000);
        assert_eq!(trades[0].side, AggressorSide::Buy);
        assert!(
            trades
                .iter()
                .all(|trade| !trade.aggregated && trade.received_at_ms == 3)
        );
        let found = totals(&trades).unwrap().unwrap();
        assert_eq!(found, expected());
        // The last file row (id 102, 0.1862) is not the close: the
        // greatest timestamp decides, and row 103 holds it.
        assert_eq!(found.close, Decimal::from_str_exact("0.1952").unwrap());
        // Within one second the greatest trade id decides the close,
        // even when the file order says otherwise.
        let tied = parse_rows(
            "trade_id,timestamp,price,side,size(base)\n7,100,3,buy,1\n5,100,2,buy,1\n".as_bytes(),
            0,
        )
        .unwrap();
        assert_eq!(
            totals(&tied).unwrap().unwrap().close,
            Decimal::from_str_exact("3").unwrap()
        );
        assert!(matches(Some(&found), &expected()));
        assert!(!matches(None, &expected()));
        let short = totals(&trades[..3]).unwrap().unwrap();
        assert!(!matches(Some(&short), &expected()));
        assert!(totals(&[]).unwrap().is_none());
    }

    /// Unknown headers and sides fail.
    #[test]
    fn rejects_malformed_rows() {
        for text in [
            "a,b\n1,2\n",
            "trade_id,timestamp,price,side,size(base)\n1,2,3,hold,4\n",
            "trade_id,timestamp,price,side,size(base)\n1,2,3,buy\n",
        ] {
            assert!(parse_rows(text.as_bytes(), 0).is_err(), "{text}");
        }
    }

    /// A verified day is archived once and its parts are cached.
    #[tokio::test]
    async fn import_verifies_the_day_and_archives_it() {
        let cache = cache_dir("import");
        let double = Arc::new(Mutex::new(DoubleState {
            part: zip_bytes(PART_CSV, "XTZUSDT_UMCBL_20261121_001.csv"),
            ..DoubleState::default()
        }));
        let (origin, server) = spawn_bitget(Arc::clone(&double)).await;
        double.lock().unwrap().listing = Some(listing(&origin));
        double.lock().unwrap().kline = Some(kline());
        let client = archive(&cache, &origin, Arc::new(ManualClock(AtomicU64::new(0))));
        let imported = client.import_day(&xtz(), day(), 7).await.unwrap();
        assert!(imported.imported);
        assert_eq!(imported.coverage, Some(day_bounds(day())));
        assert!(!imported.seconds.is_empty());
        assert!(imported.seconds.iter().all(archivable));
        let listed = double.lock().unwrap().list_calls;
        assert!(client.day_files("XTZUSDT", day()).await.unwrap().is_some());
        assert_eq!(double.lock().unwrap().list_calls, listed);
        let folder = client.day_dir("XTZUSDT", day());
        assert!(folder.join(MANIFEST).exists());
        assert!(folder.join("XTZUSDT_20261121_001.zip").exists());
        // The kline is asked for the day's UTC+8 end, two rows at most.
        let queries = double.lock().unwrap().queries.clone();
        assert!(queries.iter().any(|query| {
            query.contains(&("symbol".to_owned(), "XTZUSDT".to_owned()))
                && query.contains(&("productType".to_owned(), "USDT-FUTURES".to_owned()))
                && query.contains(&("granularity".to_owned(), "1D".to_owned()))
                && query.contains(&("endTime".to_owned(), "1795276800000".to_owned()))
                && query.contains(&("limit".to_owned(), "2".to_owned()))
        }));
        server.abort();
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// A truncated part fails verification; nothing is cached.
    #[tokio::test]
    async fn a_day_that_does_not_match_its_kline_is_rejected() {
        let cache = cache_dir("mismatch");
        let truncated = PART_CSV.lines().take(3).collect::<Vec<_>>().join("\n") + "\n";
        let double = Arc::new(Mutex::new(DoubleState {
            part: zip_bytes(&truncated, "XTZUSDT_UMCBL_20261121_001.csv"),
            ..DoubleState::default()
        }));
        let (origin, server) = spawn_bitget(Arc::clone(&double)).await;
        double.lock().unwrap().listing = Some(listing(&origin));
        double.lock().unwrap().kline = Some(kline());
        let client = archive(&cache, &origin, Arc::new(ManualClock(AtomicU64::new(0))));
        assert!(matches!(
            client.import_day(&xtz(), day(), 0).await,
            Err(MarketError::Unavailable)
        ));
        assert!(!client.day_dir("XTZUSDT", day()).exists());
        server.abort();
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// A day Bitget has not listed yet returns `None` for a while.
    #[tokio::test]
    async fn unlisted_day_is_not_rerequested() {
        let cache = cache_dir("unlisted");
        let double = Arc::new(Mutex::new(DoubleState {
            listing: Some(json!({"code": "200", "data": []})),
            ..DoubleState::default()
        }));
        let (origin, server) = spawn_bitget(Arc::clone(&double)).await;
        let client = archive(&cache, &origin, Arc::new(ManualClock(AtomicU64::new(0))));
        let imported = client.import_day(&xtz(), day(), 0).await.unwrap();
        assert!(!imported.imported);
        assert!(client.day_files("XTZUSDT", day()).await.unwrap().is_none());
        assert_eq!(double.lock().unwrap().list_calls, 1);
        server.abort();
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// Duplicates collapse, other days are skipped, and odd hosts, codes
    /// and names are refused.
    #[tokio::test]
    async fn list_calls_are_deduplicated_and_validated() {
        let cache = cache_dir("listing");
        let double = Arc::new(Mutex::new(DoubleState::default()));
        let (origin, server) = spawn_bitget(Arc::clone(&double)).await;
        let client = archive(
            &cache,
            &origin,
            Arc::new(ManualClock(AtomicU64::new(10_000))),
        );
        let entry = listing_entry(&origin);
        let other_day = json!({"dateTime": 1, "fileUrl": entry["fileUrl"].clone()});
        double.lock().unwrap().listing = Some(json!({
            "code": "200",
            "data": [entry.clone(), entry.clone(), other_day],
        }));
        assert_eq!(
            client.list_parts("XTZUSDT", day()).await.unwrap(),
            Some(vec![format!(
                "{origin}/online/trades/UMCBL/XTZUSDT/XTZUSDT_20261121_001.zip"
            )])
        );
        // The request body carries the day and the futures/trades/daily
        // business codes.
        double.lock().unwrap().listing = Some(json!({
            "code": "200",
            "data": [json!({"dateTime": 1_795_190_400_000u64,
                "fileUrl": "https://evil.example/x_001.zip"})],
        }));
        assert!(matches!(
            client.list_parts("XTZUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        double.lock().unwrap().listing = Some(json!({
            "code": "200",
            "data": [json!({"dateTime": 1_795_190_400_000u64,
                "fileUrl": format!("{origin}/online/trades/x.zip")})],
        }));
        assert!(matches!(
            client.list_parts("XTZUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        for (body, status) in [
            (json!({"code": "400"}), None),
            (json!({"code": "200", "data": []}), Some(429)),
            (json!({"code": "200"}), Some(503)),
        ] {
            double.lock().unwrap().listing = Some(body);
            double.lock().unwrap().listing_status = status;
            let result = client.list_parts("XTZUSDT", day()).await;
            if status == Some(429) {
                assert!(matches!(result, Err(MarketError::RateLimited)));
            } else {
                assert!(matches!(result, Err(MarketError::Unavailable)));
            }
        }
        double.lock().unwrap().listing_status = None;
        double.lock().unwrap().listing = None;
        double.lock().unwrap().listing_raw = Some(b"<html>".to_vec());
        assert!(matches!(
            client.list_parts("XTZUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        server.abort();
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// A listed part that is gone, or no kline to compare, is an error;
    /// partial downloads are removed.
    #[tokio::test]
    async fn missing_parts_and_klines_fail_the_day() {
        let cache = cache_dir("missing");
        let double = Arc::new(Mutex::new(DoubleState {
            part: zip_bytes(PART_CSV, "XTZUSDT_UMCBL_20261121_001.csv"),
            ..DoubleState::default()
        }));
        let (origin, server) = spawn_bitget(Arc::clone(&double)).await;
        double.lock().unwrap().listing = Some(listing(&origin));
        double.lock().unwrap().kline = Some(kline());
        let client = archive(&cache, &origin, Arc::new(ManualClock(AtomicU64::new(0))));
        double.lock().unwrap().part_status = Some(403);
        assert!(matches!(
            client.day_files("XTZUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        double.lock().unwrap().part_status = None;
        // Point the listing at a refused port: same trusted host, dead.
        double.lock().unwrap().listing = Some(json!({
            "code": "200",
            "data": [json!({"dateTime": 1_795_190_400_000u64,
                "fileUrl": "http://127.0.0.1:9/XTZUSDT_20261121_001.zip"})],
        }));
        assert!(matches!(
            client.day_files("XTZUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        assert!(part_files(&cache).is_empty());
        double.lock().unwrap().listing = Some(listing(&origin));
        double.lock().unwrap().kline = Some(json!({"data": []}));
        assert!(matches!(
            client.expected_totals("XTZUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        double.lock().unwrap().kline_status = Some(500);
        double.lock().unwrap().kline = None;
        assert!(matches!(
            client.expected_totals("XTZUSDT", day()).await,
            Err(MarketError::Unavailable)
        ));
        server.abort();
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// Corrupt zips, foreign days and tradeless parts reject the import
    /// and discard the day.
    #[tokio::test]
    async fn unreadable_or_foreign_parts_are_discarded() {
        let cache = cache_dir("discarded");
        let late = "trade_id,timestamp,price,side,size(base)\n1,1795276800000,1,buy,1\n";
        let late_kline = json!({"code": "00000", "data": [
            json!(["1795190400000", "1", "1", "1", "1", "1", "1"])
        ]});
        for (payload, expected_kline) in [
            (b"not a zip".to_vec(), None),
            (
                zip_bytes(late, "XTZUSDT_UMCBL_20261121_001.csv"),
                Some(late_kline),
            ),
            (zip_bytes("x", "a.txt"), None),
        ] {
            let double = Arc::new(Mutex::new(DoubleState {
                part: payload,
                ..DoubleState::default()
            }));
            let (origin, server) = spawn_bitget(Arc::clone(&double)).await;
            double.lock().unwrap().listing = Some(listing(&origin));
            double.lock().unwrap().kline = Some(expected_kline.unwrap_or_else(kline));
            let client = archive(&cache, &origin, Arc::new(ManualClock(AtomicU64::new(0))));
            assert!(matches!(
                client.import_day(&xtz(), day(), 0).await,
                Err(MarketError::Unavailable)
            ));
            assert!(!client.day_dir("XTZUSDT", day()).exists());
            server.abort();
        }
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// Retention removes cached days wholly before the cut-off.
    #[tokio::test]
    async fn prunes_days_before_the_cutoff() {
        let cache = cache_dir("prune");
        assert_eq!(
            BitgetArchive::new(cache.join("none"))
                .unwrap()
                .prune(0)
                .await,
            0
        );
        let client = archive(
            &cache,
            "http://127.0.0.1:9",
            Arc::new(ManualClock(AtomicU64::new(0))),
        );
        for offset in [0, 1] {
            let folder = client.day_dir("XTZUSDT", minus_days(day(), offset));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("p_001.zip"), b"z").unwrap();
        }
        std::fs::create_dir_all(cache.join("XTZUSDT").join("notes")).unwrap();
        assert_eq!(client.prune(day_bounds(day()).0).await, 1);
        assert!(client.day_dir("XTZUSDT", day()).exists());
        assert!(!client.day_dir("XTZUSDT", minus_days(day(), 1)).exists());
        let _ = std::fs::remove_dir_all(&cache);
    }

    /// The trait reports the venue, note and UTC+8 day math.
    #[test]
    fn reports_venue_and_day_bounds() {
        let cache = cache_dir("surface");
        let client = BitgetArchive::new(&cache).unwrap();
        assert_eq!(client.venue(), Venue::Bitget);
        assert!(!client.note().is_empty());
        assert_eq!(client.day_of(1_795_190_400_000), day());
        assert_eq!(client.day_of(1_795_190_399_999), minus_days(day(), 1));
        assert_eq!(client.day_bounds(day()), day_bounds(day()));
        assert_eq!(
            client.day_bounds(day()).1 - client.day_bounds(day()).0,
            DAY_MS
        );
        let _ = std::fs::remove_dir_all(&cache);
    }
}
