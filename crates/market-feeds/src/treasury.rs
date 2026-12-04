// SPDX-License-Identifier: AGPL-3.0-only
//! US Treasury par and par real yield curves (official, free, no key).
//!
//! Source: the Daily Treasury Par Yield Curve Rates and Daily Treasury Par
//! Real Yield Curve Rates of the US Department of the Treasury, read from the
//! per-year CSV export of home.treasury.gov:
//! `/resource-center/data-chart-center/interest-rates/daily-treasury-rates.csv/{year}/all?type={curve}&field_tdr_date_value={year}&page&_format=csv`.
//! One request reads one curve and calendar year; rows are newest first with
//! `MM/DD/YYYY` dates and yields in percent; an empty cell means the tenor
//! was not published that day. Column labels vary (`1 Mo`, `1.5 Month`,
//! `10 Yr`, real `5 YR`) and are normalized, so a year without a column has
//! no bar for that tenor.
//!
//! Bars are daily on the USBOND calendar with O=H=L=C = the yield and zero
//! volume; weekly and monthly bars are aggregated from them. Missing values
//! are never synthesized, so a tenor that was not published stays a gap. A
//! day's yields are published in the New York evening; the current year is
//! re-read lazily, at most every 15 minutes once a new day is due and every
//! six hours otherwise. `FRED_*` series are delegated to [`Fred`].
//! [Treasury interest rate data](https://home.treasury.gov/treasury-daily-interest-rate-xml-feed)

use crate::{
    exact_decimal,
    fred::{self, Fred},
    http::{self, MAX_RESPONSE_BYTES, client},
};
use futures_util::future::BoxFuture;
use jiff::civil::Date;
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError,
    Series,
    calendar::USBOND,
    coverage::clip_range,
    session_bars::{BarReceipt, BarValues, aggregate, session_candle},
};
use rust_decimal::Decimal;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

/// Provenance label of Treasury CSV observations.
pub const SOURCE: Source = Source::new(Venue::Treasury, Transport::Csv);
/// CSV export path below the origin, with `{year}` substituted.
const CSV_PATH: &str = "/resource-center/data-chart-center/interest-rates/daily-treasury-rates.csv";
/// Daily, weekly and monthly bars; there is no intraday data.
const TIMEFRAMES: &[Timeframe] = &[Timeframe::Day, Timeframe::Week, Timeframe::Month];
/// Minimum interval between re-reads while a new day is due.
const POLL_MS: u64 = 15 * 60_000;
/// Re-read interval of the current year otherwise.
const REFRESH_MS: u64 = 6 * 3_600_000;
/// Hours from the 08:00 session open to the 18:00 New York publication.
const PUBLISH_AFTER_OPEN_MS: u64 = 10 * 3_600_000;
/// Delay between live polls; the year cache decides whether one reads.
const POLL_INTERVAL: Duration = Duration::from_millis(POLL_MS);
/// Bars one history call may report.
const HISTORY_PAGE: u64 = 10_000;

/// Published yield curve.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Curve {
    /// Daily Treasury Par Yield Curve Rates.
    Nominal,
    /// Daily Treasury Par Real Yield Curve Rates.
    Real,
}

impl Curve {
    /// Returns the CSV export `type` parameter.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Nominal => "daily_treasury_yield_curve",
            Self::Real => "daily_treasury_real_yield_curve",
        }
    }

    /// Returns the first year Treasury published the curve.
    const fn first_year(self) -> i16 {
        match self {
            Self::Nominal => 1990,
            Self::Real => 2003,
        }
    }
}

/// One published yield series.
#[derive(Clone, Copy, Debug)]
pub struct Tenor {
    /// Native ID such as `UST10Y` or `TIPS5Y`.
    pub code: &'static str,
    /// Curve publishing the tenor.
    pub curve: Curve,
    /// Normalized column key such as `10y` or `1.5m`.
    pub key: &'static str,
    /// Human-readable name.
    pub name: &'static str,
    /// First date Treasury published the tenor, verified from the CSVs.
    pub first_published: Date,
}

/// Returns the tenor `code` of `curve` with column `key`, `name` and first
/// publication date `first`.
const fn tenor(
    code: &'static str,
    curve: Curve,
    key: &'static str,
    name: &'static str,
    first: Date,
) -> Tenor {
    Tenor {
        code,
        curve,
        key,
        name,
        first_published: first,
    }
}

/// The 19 published nominal and real par yield series.
pub const TENORS: [Tenor; 19] = [
    tenor(
        "UST1M",
        Curve::Nominal,
        "1m",
        "1-month par yield",
        Date::constant(2001, 7, 31),
    ),
    tenor(
        "UST1.5M",
        Curve::Nominal,
        "1.5m",
        "6-week par yield",
        Date::constant(2025, 2, 18),
    ),
    tenor(
        "UST2M",
        Curve::Nominal,
        "2m",
        "2-month par yield",
        Date::constant(2018, 10, 16),
    ),
    tenor(
        "UST3M",
        Curve::Nominal,
        "3m",
        "3-month par yield",
        Date::constant(1990, 1, 2),
    ),
    tenor(
        "UST4M",
        Curve::Nominal,
        "4m",
        "4-month par yield",
        Date::constant(2022, 10, 19),
    ),
    tenor(
        "UST6M",
        Curve::Nominal,
        "6m",
        "6-month par yield",
        Date::constant(1990, 1, 2),
    ),
    tenor(
        "UST1Y",
        Curve::Nominal,
        "1y",
        "1-year par yield",
        Date::constant(1990, 1, 2),
    ),
    tenor(
        "UST2Y",
        Curve::Nominal,
        "2y",
        "2-year par yield",
        Date::constant(1990, 1, 2),
    ),
    tenor(
        "UST3Y",
        Curve::Nominal,
        "3y",
        "3-year par yield",
        Date::constant(1990, 1, 2),
    ),
    tenor(
        "UST5Y",
        Curve::Nominal,
        "5y",
        "5-year par yield",
        Date::constant(1990, 1, 2),
    ),
    tenor(
        "UST7Y",
        Curve::Nominal,
        "7y",
        "7-year par yield",
        Date::constant(1990, 1, 2),
    ),
    tenor(
        "UST10Y",
        Curve::Nominal,
        "10y",
        "10-year par yield",
        Date::constant(1990, 1, 2),
    ),
    tenor(
        "UST20Y",
        Curve::Nominal,
        "20y",
        "20-year par yield",
        Date::constant(1993, 10, 1),
    ),
    tenor(
        "UST30Y",
        Curve::Nominal,
        "30y",
        "30-year par yield",
        Date::constant(1990, 1, 2),
    ),
    tenor(
        "TIPS5Y",
        Curve::Real,
        "5y",
        "5-year par real yield",
        Date::constant(2003, 1, 2),
    ),
    tenor(
        "TIPS7Y",
        Curve::Real,
        "7y",
        "7-year par real yield",
        Date::constant(2003, 1, 2),
    ),
    tenor(
        "TIPS10Y",
        Curve::Real,
        "10y",
        "10-year par real yield",
        Date::constant(2003, 1, 2),
    ),
    tenor(
        "TIPS20Y",
        Curve::Real,
        "20y",
        "20-year par real yield",
        Date::constant(2004, 7, 27),
    ),
    tenor(
        "TIPS30Y",
        Curve::Real,
        "30y",
        "30-year par real yield",
        Date::constant(2010, 2, 22),
    ),
];

/// Yields in percent per date and normalized tenor key.
pub type Rows = BTreeMap<Date, BTreeMap<String, Decimal>>;

/// Returns the tenor with native ID `code`.
fn find_tenor(code: &str) -> Option<&'static Tenor> {
    TENORS.iter().find(|tenor| tenor.code == code)
}

/// Normalizes the CSV column `label` (`1 Mo`, `1.5 Month`, `10 Yr`, `5 YR`)
/// to a tenor key such as `1m` or `10y`; None for other columns.
pub fn column_key(label: &str) -> Option<String> {
    let label = label.trim().trim_matches('"').trim();
    let digits = label
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(label.len());
    let (number, rest) = label.split_at(digits);
    if number.is_empty() {
        return None;
    }
    let unit = rest.trim().to_ascii_lowercase();
    let unit = unit.strip_suffix('s').unwrap_or(&unit);
    let suffix = match unit {
        "mo" | "month" => "m",
        "yr" | "year" => "y",
        _ => return None,
    };
    Some(format!("{number}{suffix}"))
}

/// Parses one `MM/DD/YYYY` CSV date.
fn csv_date(text: &str) -> Result<Date, MarketError> {
    let mut parts = text.trim().split('/').map(str::parse::<i32>);
    let (Some(Ok(month)), Some(Ok(day)), Some(Ok(year)), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(MarketError::Unavailable);
    };
    Date::new(
        i16::try_from(year).map_err(|_| MarketError::Unavailable)?,
        i8::try_from(month).map_err(|_| MarketError::Unavailable)?,
        i8::try_from(day).map_err(|_| MarketError::Unavailable)?,
    )
    .map_err(|_| MarketError::Unavailable)
}

/// Parses one year of a yield-curve CSV export `text`, omitting blank and
/// `N/A` cells. Returns Unavailable when the body is not the expected CSV.
pub fn parse_csv(text: &str) -> Result<Rows, MarketError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes());
    let mut records = reader.records();
    let header = match records.next() {
        Some(Ok(header)) => header,
        _ => return Err(MarketError::Unavailable),
    };
    if !header
        .get(0)
        .is_some_and(|first| first.trim().eq_ignore_ascii_case("date"))
    {
        return Err(MarketError::Unavailable);
    }
    let keys: Vec<Option<String>> = header.iter().skip(1).map(column_key).collect();
    let mut rows = Rows::new();
    for record in records {
        let record = record.map_err(|_| MarketError::Unavailable)?;
        let Some(first) = record
            .get(0)
            .map(str::trim)
            .filter(|first| !first.is_empty())
        else {
            continue;
        };
        let day = csv_date(first)?;
        let mut values = BTreeMap::new();
        for (key, cell) in keys.iter().zip(record.iter().skip(1)) {
            let cell = cell.trim();
            let Some(key) = key else { continue };
            if cell.is_empty() || cell.eq_ignore_ascii_case("N/A") {
                continue;
            }
            values.insert(key.clone(), exact_decimal(cell)?);
        }
        rows.insert(day, values);
    }
    Ok(rows)
}

/// Returns the New York date of epoch `ts_ms`.
fn ny_date(ts_ms: u64) -> Option<Date> {
    USBOND.local_day(ts_ms)
}

/// Returns the newest session whose yields should be published by `now_ms`
/// (after 18:00 New York on the session's day), or None when no session of
/// the last 14 days is due yet.
pub fn due_day(now_ms: u64) -> Option<Date> {
    let mut day = ny_date(now_ms)?;
    for _ in 0..14 {
        if let Some(session) = USBOND.session(day)
            && session.open_ms + PUBLISH_AFTER_OPEN_MS <= now_ms
        {
            return Some(day);
        }
        day = day.yesterday().ok()?;
    }
    None
}

/// Converts the parsed `rows` of `tenor` to daily USBOND bars of the series
/// `instrument` at receipt time `now_ms`. Returns the ascending bars and the
/// number of dated values skipped because the date is not a session.
pub fn daily_bars(
    rows: &Rows,
    tenor: &Tenor,
    instrument: &Instrument,
    now_ms: u64,
) -> Result<(Vec<Candle>, usize), MarketError> {
    let series = Series {
        instrument: instrument.clone(),
        timeframe: Timeframe::Day,
    };
    let mut bars = Vec::new();
    let mut skipped = 0;
    for (day, values) in rows {
        let Some(value) = values.get(tenor.key).copied() else {
            continue;
        };
        let Some(session) = USBOND.session(*day) else {
            skipped += 1;
            continue;
        };
        bars.push(session_candle(
            &USBOND,
            &series,
            session.open_ms,
            BarValues::ohlcv(value, value, value, value, Decimal::ZERO),
            BarReceipt {
                source: SOURCE,
                feed_state: FeedState::Live,
                now_ms,
                is_final: Some(true),
            },
        )?);
    }
    Ok((bars, skipped))
}

/// Cached rows of one curve and year.
struct Year {
    /// Parsed yields.
    rows: Rows,
    /// Epoch milliseconds when they were read.
    fetched_ms: u64,
}

/// Returns whether the cached `rows` of past `year` reach its last session.
fn year_complete(rows: &Rows, year: i16) -> bool {
    let Ok(mut day) = Date::new(year, 12, 31) else {
        return false;
    };
    for _ in 0..14 {
        if USBOND.session(day).is_some() {
            return rows.keys().next_back().is_some_and(|newest| *newest >= day);
        }
        let Ok(previous) = day.yesterday() else {
            return false;
        };
        day = previous;
    }
    false
}

/// Returns whether the cached `entry` of `year` must be re-read at `now_ms`
/// because newer rows can exist.
fn stale(year: i16, entry: &Year, now_ms: u64) -> bool {
    let Some(due) = due_day(now_ms) else {
        return false;
    };
    if due.year() < year {
        return false;
    }
    if due.year() > year {
        // A past year is final once read in a later year, or once its rows
        // reach the year's last session.
        let newest = entry.rows.keys().next_back().copied();
        let short = newest.is_none_or(|newest| newest < Date::constant(year, 12, 31));
        return ny_date(entry.fetched_ms).is_some_and(|read| read.year() == year)
            && short
            && !year_complete(&entry.rows, year);
    }
    let age = now_ms.saturating_sub(entry.fetched_ms);
    match entry.rows.keys().next_back() {
        Some(newest) if *newest >= due => age >= REFRESH_MS,
        _ => age >= POLL_MS,
    }
}

/// Returns the most sessions one `timeframe` bar can hold.
const fn sessions_per_bar(timeframe: Timeframe) -> u64 {
    match timeframe {
        Timeframe::Week => 5,
        Timeframe::Month => 23,
        _ => 1,
    }
}

/// Public Treasury origin.
pub struct TreasuryEndpoints {
    /// HTTP origin serving the per-year CSV export.
    pub rest: String,
}

impl Default for TreasuryEndpoints {
    /// Uses the production home.treasury.gov origin, which needs no key.
    fn default() -> Self {
        Self {
            rest: "https://home.treasury.gov".into(),
        }
    }
}

/// Serves `treasury:rate:*` daily, weekly and monthly yields.
pub struct Treasury {
    /// Treasury CSV transport and year cache, shared with polling streams.
    rest: Arc<Rest>,
    /// Optional FRED reader for `FRED_*` series.
    fred: Option<Arc<Fred>>,
}

/// Treasury CSV transport and year cache.
struct Rest {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured origin.
    endpoints: TreasuryEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Rows per curve and year; the lock serializes year reads.
    years: Mutex<HashMap<(Curve, i16), Year>>,
}

impl Rest {
    /// Returns the rows of `curve` in `year`, reading them when missing or
    /// stale; empty before the curve's first year.
    async fn year(&self, curve: Curve, year: i16) -> Result<Rows, MarketError> {
        if year < curve.first_year() {
            return Ok(Rows::new());
        }
        let mut years = self.years.lock().await;
        let now = self.clock.now_ms();
        if let Some(entry) = years.get(&(curve, year))
            && !stale(year, entry, now)
        {
            return Ok(entry.rows.clone());
        }
        let url = format!(
            "{}{CSV_PATH}/{year}/all",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[
            ("type", curve.as_str().to_owned()),
            ("field_tdr_date_value", year.to_string()),
            ("page", String::new()),
            ("_format", "csv".to_owned()),
        ]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        if reply.status != 200 {
            return Err(MarketError::Unavailable);
        }
        let text = std::str::from_utf8(&reply.body).map_err(|_| MarketError::Unavailable)?;
        let rows = parse_csv(text)?;
        years.insert(
            (curve, year),
            Year {
                rows: rows.clone(),
                fetched_ms: self.clock.now_ms(),
            },
        );
        Ok(rows)
    }

    /// Collects the daily bars of `tenor` for `instrument` in `[start_ms,
    /// end_ms)`, newest years first, stopping once `wanted` bars are in range.
    /// Also returns the close of the newest session published in the years
    /// read, before which the data is complete; zero when none was.
    async fn daily(
        &self,
        tenor: &Tenor,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        wanted: Option<u64>,
    ) -> Result<(Vec<Candle>, u64), MarketError> {
        let now = self.clock.now_ms();
        let first_year = ny_date(start_ms).map_or(tenor.curve.first_year(), |day| {
            day.year().max(tenor.curve.first_year())
        });
        let last_year = ny_date((end_ms - 1).min(now))
            .ok_or(MarketError::Unavailable)?
            .year();
        let in_range = |bar: &Candle| start_ms <= bar.start_ms && bar.start_ms < end_ms;
        let mut rows = Rows::new();
        let mut newest = None;
        for year in (first_year..=last_year).rev() {
            let year_rows = self.year(tenor.curve, year).await?;
            if newest.is_none() {
                newest = year_rows.keys().next_back().copied();
            }
            rows.extend(year_rows);
            if let Some(wanted) = wanted {
                let (bars, _) = daily_bars(&rows, tenor, instrument, now)?;
                if bars.iter().filter(|bar| in_range(bar)).count() as u64 >= wanted {
                    break;
                }
            }
        }
        let (bars, _) = daily_bars(&rows, tenor, instrument, now)?;
        let covered = newest
            .and_then(|day| USBOND.session(day))
            .map_or(0, |session| session.close_ms);
        Ok((bars.into_iter().filter(in_range).collect(), covered))
    }

    /// Fetches the bars of the Treasury `series` with tenor `tenor` in
    /// `[start_ms, end_ms)`, keeping the newest `limit`, labelled with
    /// `feed_state`.
    async fn fetch(
        &self,
        tenor: &Tenor,
        series: &Series,
        start_ms: u64,
        end_ms: u64,
        limit: Option<u64>,
    ) -> Result<Vec<Candle>, MarketError> {
        if end_ms <= start_ms {
            return Ok(Vec::new());
        }
        let timeframe = series.timeframe;
        let grid_start = USBOND.floor(timeframe, start_ms).unwrap_or(start_ms);
        let wanted = limit.map(|limit| limit.saturating_mul(sessions_per_bar(timeframe)));
        let (daily, covered) = self
            .daily(
                tenor,
                &series.instrument,
                grid_start.min(start_ms),
                end_ms,
                wanted,
            )
            .await?;
        let rows = if timeframe == Timeframe::Day {
            daily
        } else {
            aggregate(
                &daily,
                &USBOND,
                timeframe,
                self.clock.now_ms(),
                covered,
                None,
            )?
        };
        Ok(clip_range(rows, start_ms, end_ms, limit))
    }
}

/// Target of one series: a Treasury tenor or a FRED series.
enum Target {
    /// A par or par real yield of the CSV export.
    Tenor(&'static Tenor),
    /// A whitelisted FRED series.
    Fred,
}

/// Resolves `instrument` to its target, or InvalidRequest for another venue,
/// market type or unknown series.
fn target(instrument: &Instrument) -> Result<Target, MarketError> {
    if instrument.venue() != Venue::Treasury || instrument.market_type() != MarketType::Rate {
        return Err(MarketError::InvalidRequest("not a Treasury rate series"));
    }
    if fred::is_fred(instrument) {
        return fred::series_id(instrument)
            .map(|_| Target::Fred)
            .ok_or(MarketError::InvalidRequest("unknown FRED series"));
    }
    find_tenor(instrument.venue_market_id())
        .map(Target::Tenor)
        .ok_or(MarketError::InvalidRequest("unknown Treasury yield series"))
}

/// Message returned for a FRED series while FRED is not configured.
const FRED_MISSING: &str =
    "configure JOSEPH_FRED_API_KEY (or JOSEPH_FRED_API_KEY_FILE) to read FRED series";

impl Treasury {
    /// Builds the Treasury reader for `endpoints`, delegating `FRED_*` series
    /// to the optional `fred`, and timestamps data with `clock`. Returns
    /// Unavailable if the HTTP client cannot initialize; no request is made.
    pub fn new(
        endpoints: TreasuryEndpoints,
        fred: Option<Fred>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            rest: Arc::new(Rest {
                http: client()?,
                endpoints,
                clock,
                years: Mutex::default(),
            }),
            fred: fred.map(Arc::new),
        })
    }

    /// Fetches `series` bars in `[start_ms, end_ms)`, keeping the newest
    /// `limit`, from the CSV export or from FRED.
    async fn fetch(
        &self,
        series: &Series,
        start_ms: u64,
        end_ms: u64,
        limit: Option<u64>,
    ) -> Result<Vec<Candle>, MarketError> {
        match target(&series.instrument)? {
            Target::Tenor(tenor) => {
                self.rest
                    .fetch(tenor, series, start_ms, end_ms, limit)
                    .await
            }
            Target::Fred => match &self.fred {
                Some(fred) => fred.fetch(series, start_ms, end_ms, limit).await,
                None => Err(MarketError::NotConfigured(FRED_MISSING)),
            },
        }
    }

    /// Returns a stream that re-reads the previous and current bars of
    /// `series` every 15 minutes, labelled `POLL`. The year cache sends a
    /// request only while a new day is due or the cache is old. A failed
    /// poll ends the stream with its error, so the market application
    /// backfills and retries.
    async fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        target(&series.instrument)?;
        let rest = self.rest.clone();
        let fred = self.fred.clone();
        Ok(Box::pin(async_stream::try_stream! {
            loop {
                let timeframe = series.timeframe;
                let now = rest.clock.now_ms();
                let current = USBOND.floor(timeframe, now).ok_or(MarketError::Unavailable)?;
                let start = USBOND.shift(timeframe, current, -1).unwrap_or(current);
                let end = USBOND.end_of(timeframe, current).ok_or(MarketError::Unavailable)?;
                let bars = match target(&series.instrument)? {
                    Target::Tenor(tenor) => rest.fetch(tenor, &series, start, end, None).await?,
                    Target::Fred => match &fred {
                        Some(fred) => fred.fetch(&series, start, end, None).await?,
                        None => Err(MarketError::NotConfigured(FRED_MISSING))?,
                    },
                };
                for mut bar in bars {
                    bar.feed_state = FeedState::Poll;
                    yield bar;
                }
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        }))
    }
}

impl MarketDataPort for Treasury {
    /// Serves the 19 par yield series and, by ID, the whitelisted FRED
    /// series at 1d, 1w and 1M, polling for new publications.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        target(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: HISTORY_PAGE,
            live: LiveMode::Polling {
                interval: POLL_INTERVAL,
            },
        })
    }

    /// Reports live Treasury CSV or FRED provenance; a FRED series without a
    /// configured key is unavailable.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        if fred::is_fred(&series.instrument) {
            let state = if self.fred.as_ref().is_some_and(|fred| fred.configured()) {
                FeedState::Live
            } else {
                FeedState::Unavailable
            };
            return (state, fred::SOURCE);
        }
        (FeedState::Live, SOURCE)
    }

    /// Returns yield bars for `window`, with upstream errors propagated.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            self.fetch(
                &window.series,
                window.from_ms,
                window.to_ms,
                Some(window.limit),
            )
            .await
        })
    }

    /// Opens a polling stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.open(series))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{credentials::Secret, fred::FredEndpoints};
    use axum::{Router, extract::Path, extract::Query, routing::get};
    use joseph_market_core::{HistoryQuery, Market};
    use std::sync::{
        Mutex as StdMutex,
        atomic::{AtomicU64, Ordering},
    };

    /// Nominal 2026 export, captured live.
    const NOMINAL_2026: &str =
        include_str!("../../../joseph-market-engine/fixtures/venues/treasury/nominal_2026.csv");
    /// Nominal 2002 export with the 30-year gap.
    const NOMINAL_2002: &str =
        include_str!("../../../joseph-market-engine/fixtures/venues/treasury/nominal_2002.csv");
    /// Nominal 1990 export, the first year.
    const NOMINAL_1990: &str =
        include_str!("../../../joseph-market-engine/fixtures/venues/treasury/nominal_1990.csv");
    /// Real 2026 export.
    const REAL_2026: &str =
        include_str!("../../../joseph-market-engine/fixtures/venues/treasury/real_2026.csv");
    /// Header-only CSV.
    const HEADER: &str = "Date,\"10 Yr\"\n";
    /// Sunday 2026-11-22 23:30 New York, the contract tests' clock.
    const SUNDAY: u64 = 1_795_408_205_000;

    /// Manually advanced test clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the manually set time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Returns New York wall time `text` (`YYYY-MM-DDTHH:MM`) with the UTC
    /// `offset` such as `-05:00`, in epoch milliseconds.
    fn ny(text: &str, offset: &str) -> u64 {
        let time: jiff::Timestamp = format!("{text}:00{offset}").parse().unwrap();
        u64::try_from(time.as_millisecond()).unwrap()
    }

    /// Returns the session open of local date `day`.
    fn open(day: &str) -> u64 {
        USBOND.session(day.parse().unwrap()).unwrap().open_ms
    }

    /// Returns the series `id` at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// Scripted CSV bodies per (real, year) and the years requested.
    #[derive(Default)]
    struct Script {
        /// Bodies by (real curve, year); other years serve a header only.
        bodies: StdMutex<HashMap<(bool, i16), String>>,
        /// Requested (real curve, year) in order.
        calls: StdMutex<Vec<(bool, i16)>>,
    }

    /// Serves `script` over HTTP and returns the origin and server task.
    async fn serve(script: Arc<Script>) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/resource-center/data-chart-center/interest-rates/daily-treasury-rates.csv/{year}/all",
            get(
                move |Path(year): Path<i16>, Query(query): Query<HashMap<String, String>>| {
                    let script = script.clone();
                    async move {
                        assert_eq!(query["field_tdr_date_value"], year.to_string());
                        assert_eq!(query["_format"], "csv");
                        assert_eq!(query.get("page").map(String::as_str), Some(""));
                        let real = query["type"] == "daily_treasury_real_yield_curve";
                        script.calls.lock().unwrap().push((real, year));
                        let bodies = script.bodies.lock().unwrap();
                        bodies
                            .get(&(real, year))
                            .cloned()
                            .unwrap_or_else(|| HEADER.to_owned())
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, server)
    }

    /// Returns a script serving the captured fixtures.
    fn fixtures() -> Arc<Script> {
        let script = Script::default();
        script.bodies.lock().unwrap().extend([
            ((false, 2026), NOMINAL_2026.to_owned()),
            ((false, 2002), NOMINAL_2002.to_owned()),
            ((false, 1990), NOMINAL_1990.to_owned()),
            ((true, 2026), REAL_2026.to_owned()),
        ]);
        Arc::new(script)
    }

    /// Builds a Treasury reader at `origin` with the clock `now` and an
    /// optional `fred`.
    fn treasury(origin: String, clock: Arc<ManualClock>, fred: Option<Fred>) -> Treasury {
        Treasury::new(TreasuryEndpoints { rest: origin }, fred, clock).unwrap()
    }

    /// Maps every observed label style to one tenor key.
    #[test]
    fn column_labels_normalize() {
        for (label, key) in [
            ("\"1 Mo\"", Some("1m")),
            ("1.5 Month", Some("1.5m")),
            ("10 Yr", Some("10y")),
            ("5 YR", Some("5y")),
            ("2 Years", Some("2y")),
            ("Date", None),
            ("Extrapolation Factor", None),
        ] {
            assert_eq!(column_key(label).as_deref(), key, "{label}");
        }
    }

    /// Omits blank and N/A cells and rejects bodies that are not the CSV.
    #[test]
    fn csv_parsing_skips_blanks_and_rejects_other_bodies() {
        let rows =
            parse_csv("Date,\"1 Mo\",\"30 Yr\",Other\n11/20/2026,4.19,,9\n\n10/11/2010,N/A,,\n")
                .unwrap();
        let day = |text: &str| text.parse::<Date>().unwrap();
        assert_eq!(
            rows[&day("2026-11-20")],
            BTreeMap::from([("1m".to_owned(), Decimal::new(419, 2))])
        );
        assert!(rows[&day("2010-10-11")].is_empty());
        assert!(matches!(
            parse_csv("<html>blocked</html>"),
            Err(MarketError::Unavailable)
        ));
        assert!(matches!(parse_csv(""), Err(MarketError::Unavailable)));
        assert!(matches!(
            parse_csv("Date,\"1 Mo\"\n13/45/2026,1\n"),
            Err(MarketError::Unavailable)
        ));
    }

    /// Parses the captured exports: tenors absent from early years, the
    /// 2002 30-year blank and the real curve's `YR` labels.
    #[test]
    fn parses_the_captured_exports() {
        let day = |text: &str| text.parse::<Date>().unwrap();
        let nominal = parse_csv(NOMINAL_2026).unwrap();
        let friday = &nominal[&day("2026-11-20")];
        assert_eq!(friday.len(), 14);
        assert_eq!(friday["1.5m"], Decimal::new(426, 2));
        assert_eq!(friday["10y"], Decimal::new(492, 2));
        let early = parse_csv(NOMINAL_1990).unwrap();
        assert!(
            early
                .values()
                .all(|values| !values.contains_key("1m") && !values.contains_key("20y"))
        );
        assert_eq!(early.keys().next(), Some(&day("1990-01-02")));
        let gap = parse_csv(NOMINAL_2002).unwrap();
        assert!(gap[&day("2002-02-15")].contains_key("30y"));
        assert!(!gap[&day("2002-02-19")].contains_key("30y"));
        let real = parse_csv(REAL_2026).unwrap();
        assert_eq!(real[&day("2026-11-20")]["5y"], Decimal::new(253, 2));
    }

    /// Expects yields after 18:00 New York on a session day, across DST.
    #[test]
    fn due_day_waits_for_the_evening_publication() {
        let day = |text: &str| Some(text.parse::<Date>().unwrap());
        assert_eq!(due_day(ny("2026-11-20T17:00", "-05:00")), day("2026-11-19"));
        assert_eq!(due_day(ny("2026-11-20T19:00", "-05:00")), day("2026-11-20"));
        assert_eq!(due_day(ny("2026-11-22T12:00", "-05:00")), day("2026-11-20"));
        assert_eq!(due_day(ny("2026-11-26T20:00", "-05:00")), day("2026-11-25"));
        // Summer time: 18:00 EDT is 22:00 UTC.
        assert_eq!(due_day(ny("2026-07-15T17:59", "-04:00")), day("2026-07-14"));
        assert_eq!(due_day(ny("2026-07-15T18:00", "-04:00")), day("2026-07-15"));
    }

    /// Skips a published row on a non-session day.
    #[test]
    fn daily_bars_skip_non_session_dates() {
        let day = |text: &str| text.parse::<Date>().unwrap();
        let rows = Rows::from([
            (
                day("2026-11-22"),
                BTreeMap::from([("10y".to_owned(), Decimal::from(4))]),
            ),
            (
                day("2026-11-20"),
                BTreeMap::from([("10y".to_owned(), Decimal::new(492, 2))]),
            ),
            (
                day("2026-11-19"),
                BTreeMap::from([("2y".to_owned(), Decimal::from(4))]),
            ),
        ]);
        let tenor = find_tenor("UST10Y").unwrap();
        let instrument = "treasury:rate:UST10Y".parse().unwrap();
        let (bars, skipped) = daily_bars(&rows, tenor, &instrument, SUNDAY).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(
            bars.iter().map(|bar| bar.close).collect::<Vec<_>>(),
            [Decimal::new(492, 2)]
        );
        assert_eq!(bars[0].source.to_string(), "treasury.csv");
    }

    /// Re-reads the current year every 15 minutes while a day is due, else
    /// every six hours.
    #[tokio::test]
    async fn current_year_is_polled_until_the_new_day_appears() {
        let script = Arc::new(Script::default());
        script
            .bodies
            .lock()
            .unwrap()
            .insert((false, 2026), format!("{HEADER}11/19/2026,4.90\n"));
        let (origin, server) = serve(script.clone()).await;
        let clock = Arc::new(ManualClock(AtomicU64::new(ny(
            "2026-11-20T18:01",
            "-05:00",
        ))));
        let treasury = treasury(origin, clock.clone(), None);
        let first = treasury.rest.year(Curve::Nominal, 2026).await.unwrap();
        assert_eq!(
            first.keys().next_back(),
            Some(&"2026-11-19".parse().unwrap())
        );
        clock.0.fetch_add(60_000, Ordering::SeqCst);
        treasury.rest.year(Curve::Nominal, 2026).await.unwrap();
        assert_eq!(*script.calls.lock().unwrap(), [(false, 2026)]);
        script.bodies.lock().unwrap().insert(
            (false, 2026),
            format!("{HEADER}11/20/2026,4.92\n11/19/2026,4.90\n"),
        );
        clock.0.fetch_add(15 * 60_000, Ordering::SeqCst);
        treasury.rest.year(Curve::Nominal, 2026).await.unwrap();
        assert_eq!(script.calls.lock().unwrap().len(), 2);
        clock.0.fetch_add(60 * 60_000, Ordering::SeqCst);
        treasury.rest.year(Curve::Nominal, 2026).await.unwrap();
        assert_eq!(script.calls.lock().unwrap().len(), 2);
        clock.0.fetch_add(6 * 3_600_000, Ordering::SeqCst);
        treasury.rest.year(Curve::Nominal, 2026).await.unwrap();
        assert_eq!(script.calls.lock().unwrap().len(), 3);
        assert!(
            treasury
                .rest
                .year(Curve::Real, 2002)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(script.calls.lock().unwrap().len(), 3);
        server.abort();
    }

    /// Caches a finished year; one read before year end is refreshed once.
    #[tokio::test]
    async fn past_years_are_read_once_when_complete() {
        let script = Arc::new(Script::default());
        script
            .bodies
            .lock()
            .unwrap()
            .insert((false, 2025), format!("{HEADER}12/30/2025,4.10\n"));
        let (origin, server) = serve(script.clone()).await;
        let clock = Arc::new(ManualClock(AtomicU64::new(ny(
            "2025-12-30T20:00",
            "-05:00",
        ))));
        let treasury = treasury(origin, clock.clone(), None);
        treasury.rest.year(Curve::Nominal, 2025).await.unwrap();
        clock
            .0
            .store(ny("2026-01-05T20:00", "-05:00"), Ordering::SeqCst);
        script.bodies.lock().unwrap().insert(
            (false, 2025),
            format!("{HEADER}12/31/2025,4.12\n12/30/2025,4.10\n"),
        );
        treasury.rest.year(Curve::Nominal, 2025).await.unwrap();
        treasury.rest.year(Curve::Nominal, 2025).await.unwrap();
        assert_eq!(
            *script.calls.lock().unwrap(),
            [(false, 2025), (false, 2025)]
        );
        treasury.rest.year(Curve::Nominal, 2027).await.unwrap();
        treasury.rest.year(Curve::Nominal, 2027).await.unwrap();
        assert_eq!(
            *script.calls.lock().unwrap(),
            [(false, 2025), (false, 2025), (false, 2027)]
        );
        server.abort();
    }

    /// Serves flat daily USBOND bars and aggregates weeks and months.
    #[tokio::test]
    async fn daily_weekly_monthly_bars() {
        let (origin, server) = serve(fixtures()).await;
        let clock = Arc::new(ManualClock(AtomicU64::new(SUNDAY)));
        let treasury = treasury(origin, clock, None);
        let start = ny("2026-10-31T20:00", "-04:00");
        let days = treasury
            .fetch(
                &series("treasury:rate:UST10Y", Timeframe::Day),
                start,
                SUNDAY,
                None,
            )
            .await
            .unwrap();
        let last = days.last().unwrap();
        assert_eq!(last.close, Decimal::new(492, 2));
        assert_eq!(last.start_ms, open("2026-11-20"));
        assert!(days.iter().all(|bar| bar.open == bar.close
            && bar.high == bar.low
            && bar.base_volume.is_zero()
            && bar.is_final));
        // Veterans Day is a bond holiday: no bar is synthesized for it.
        assert!(
            days.iter()
                .all(|bar| bar.start_ms != ny("2026-11-11T08:00", "-05:00"))
        );
        let weeks = treasury
            .fetch(
                &series("treasury:rate:UST10Y", Timeframe::Week),
                start,
                SUNDAY,
                None,
            )
            .await
            .unwrap();
        assert!(
            weeks.last().unwrap().is_final && weeks.last().unwrap().close == Decimal::new(492, 2)
        );
        let months = treasury
            .fetch(
                &series("treasury:rate:UST10Y", Timeframe::Month),
                start,
                SUNDAY,
                None,
            )
            .await
            .unwrap();
        assert_eq!(months.len(), 1);
        assert!(!months[0].is_final);
        assert_eq!(
            months[0].high,
            days.iter().map(|bar| bar.high).max().unwrap()
        );
        let limited = treasury
            .fetch(
                &series("treasury:rate:UST10Y", Timeframe::Day),
                0,
                SUNDAY,
                Some(3),
            )
            .await
            .unwrap();
        assert_eq!(
            limited.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            days[days.len() - 3..]
                .iter()
                .map(|bar| bar.start_ms)
                .collect::<Vec<_>>()
        );
        let real = treasury
            .fetch(
                &series("treasury:rate:TIPS5Y", Timeframe::Day),
                start,
                SUNDAY,
                None,
            )
            .await
            .unwrap();
        assert_eq!(real.last().unwrap().close, Decimal::new(253, 2));
        server.abort();
    }

    /// Produces no bar for tenors absent from a year or blank.
    #[tokio::test]
    async fn handles_tenor_gaps() {
        let (origin, server) = serve(fixtures()).await;
        let treasury = treasury(origin, Arc::new(ManualClock(AtomicU64::new(SUNDAY))), None);
        let year = (
            ny("2002-01-01T00:00", "-05:00"),
            ny("2003-01-01T00:00", "-05:00"),
        );
        let thirty = treasury
            .fetch(
                &series("treasury:rate:UST30Y", Timeframe::Day),
                year.0,
                year.1,
                None,
            )
            .await
            .unwrap();
        let gap = open("2002-02-19");
        assert!(!thirty.is_empty() && thirty.iter().all(|bar| bar.start_ms < gap));
        let first = (
            ny("1990-01-01T00:00", "-05:00"),
            ny("1991-01-01T00:00", "-05:00"),
        );
        let one = treasury
            .fetch(
                &series("treasury:rate:UST1M", Timeframe::Day),
                first.0,
                first.1,
                None,
            )
            .await
            .unwrap();
        assert!(one.is_empty());
        server.abort();
    }

    /// Validates IDs, refuses intraday timeframes and routes FRED series.
    #[tokio::test]
    async fn validates_series_and_fred_configuration() {
        let clock = Arc::new(ManualClock(AtomicU64::new(SUNDAY)));
        let treasury = treasury("http://127.0.0.1:9".into(), clock.clone(), None);
        let instrument = |id: &str| id.parse::<Instrument>().unwrap();
        assert!(
            treasury
                .capabilities(&instrument("treasury:rate:UST1.5M"))
                .is_ok()
        );
        for rejected in [
            "treasury:rate:UST99Y",
            "treasury:rate:FRED_SP500",
            "nasdaq:stock:UST10Y",
        ] {
            assert!(
                matches!(
                    treasury.capabilities(&instrument(rejected)),
                    Err(MarketError::InvalidRequest(_))
                ),
                "{rejected}"
            );
        }
        assert!(matches!(
            treasury.validate(&series("treasury:rate:UST10Y", Timeframe::Hour)),
            Err(MarketError::InvalidRequest(_))
        ));
        let dgs10 = series("treasury:rate:FRED_DGS10", Timeframe::Day);
        assert!(treasury.validate(&dgs10).is_ok());
        assert_eq!(
            treasury.history_provenance(&dgs10),
            (FeedState::Unavailable, fred::SOURCE)
        );
        assert!(matches!(
            treasury.fetch(&dgs10, 0, SUNDAY, None).await,
            Err(MarketError::NotConfigured(_))
        ));
        let keyless = Fred::new(FredEndpoints::default(), None, clock.clone()).unwrap();
        let with_keyless =
            Treasury::new(TreasuryEndpoints::default(), Some(keyless), clock.clone()).unwrap();
        assert_eq!(
            with_keyless.history_provenance(&dgs10).0,
            FeedState::Unavailable
        );
        let keyed = Fred::new(
            FredEndpoints::default(),
            Some(Secret::Value("k".into())),
            clock.clone(),
        )
        .unwrap();
        let with_key = Treasury::new(TreasuryEndpoints::default(), Some(keyed), clock).unwrap();
        assert_eq!(
            with_key.history_provenance(&dgs10),
            (FeedState::Live, fred::SOURCE)
        );
        assert_eq!(
            with_key.history_provenance(&series("treasury:rate:UST10Y", Timeframe::Day)),
            (FeedState::Live, SOURCE)
        );
        assert!(
            treasury
                .fetch(&series("treasury:rate:UST10Y", Timeframe::Day), 10, 5, None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// Treats bond holidays and weekends as closed-market time in a Market
    /// batch, while a tenor Treasury did not publish stays a reported gap.
    #[tokio::test]
    async fn market_batches_skip_holidays_and_keep_true_gaps() {
        let (origin, server) = serve(fixtures()).await;
        let clock = Arc::new(ManualClock(AtomicU64::new(SUNDAY)));
        let market = Market::new(Arc::new(treasury(origin, clock.clone(), None)), clock);
        let batch = market
            .history(
                series("treasury:rate:UST10Y", Timeframe::Day),
                HistoryQuery {
                    from_ms: Some(open("2026-11-02")),
                    to_ms: Some(SUNDAY),
                    limit: None,
                },
            )
            .await
            .unwrap();
        assert!(batch.complete, "{:?}", batch.gaps);
        assert_eq!(batch.candles.len(), 14, "15 weekdays less Veterans Day");
        assert_eq!(batch.source.to_string(), "treasury.csv");
        let thirty = market
            .history(
                series("treasury:rate:UST30Y", Timeframe::Day),
                HistoryQuery {
                    from_ms: Some(open("2002-02-11")),
                    to_ms: Some(open("2002-02-26")),
                    limit: None,
                },
            )
            .await
            .unwrap();
        // Presidents' Day 2002-02-18 is closed; the blank 30-year values from
        // 2002-02-19 stay one reported gap.
        assert_eq!(thirty.gaps.len(), 1);
        assert_eq!(
            (thirty.gaps[0].from_ms, thirty.gaps[0].to_ms),
            (open("2002-02-19"), open("2002-02-26"))
        );
        assert_eq!(thirty.candles.len(), 5);
        server.abort();
    }

    /// Polls the newest bars with POLL provenance.
    #[tokio::test]
    async fn polling_stream_reads_the_newest_bars() {
        use futures_util::StreamExt;
        let (origin, server) = serve(fixtures()).await;
        let clock = Arc::new(ManualClock(AtomicU64::new(SUNDAY)));
        let treasury = treasury(origin, clock, None);
        let mut stream = treasury
            .connect(series("treasury:rate:UST10Y", Timeframe::Day))
            .await
            .unwrap();
        let bar = stream.next().await.unwrap().unwrap();
        assert_eq!(bar.feed_state, FeedState::Poll);
        assert_eq!(bar.start_ms, open("2026-11-19"));
        let next = stream.next().await.unwrap().unwrap();
        assert_eq!(
            (next.start_ms, next.close),
            (open("2026-11-20"), Decimal::new(492, 2))
        );
        server.abort();
    }
}
