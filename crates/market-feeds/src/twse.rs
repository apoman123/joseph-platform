// SPDX-License-Identifier: AGPL-3.0-only
//! Taiwan Stock Exchange and Taipei Exchange official daily candles.
//!
//! [`TaiwanExchange`] serves `twse:{stock,etf}:*` and `tpex:{stock,etf}:*`
//! from the exchanges' free monthly reports, one month per request: TWSE's
//! `STOCK_DAY` (`/rwd/zh/afterTrading/STOCK_DAY?date=20261101&stockNo=2330&
//! response=json`, volume in shares) and TPEx's `tradingStock` (see
//! [`crate::tpex`]). Daily bars open at the XTAI session open (09:00
//! Taipei); weekly and monthly bars are aggregated on the session calendar.
//! Prices are raw: no corporate-action adjustment is applied, so a split
//! shows as the exchange reported it.
//!
//! A history call reads months newest first, at most 24 per call and only a
//! few uncached ones (4 for daily bars, 10 for weekly or monthly bars), so a
//! cold chart answers quickly and older months fill in on later calls. Each
//! month read proves its trading days up to the day it was read: a session
//! without a row there had no trade and is no gap, while unread months stay
//! gaps. A month read after it ended is cached for good; an open month is
//! read again after 30 minutes, or 10 once today's closed session is
//! missing. The published holiday schedules add announced closures to the
//! XTAI calendar once a day.
//!
//! Intraday bars come from the MIS recorder or SinoPac Shioaji in the Python
//! service and are not served here; today's bar appears once the report
//! publishes it. Live updates poll the current month's report.
//! [TWSE OpenAPI](https://openapi.twse.com.tw/)

use crate::{
    exact_decimal,
    http::{self, MAX_RESPONSE_BYTES},
    tpex,
};
use futures_util::future::BoxFuture;
use jiff::{
    civil::{Date, Weekday},
    tz::{Offset, TimeZone},
};
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort,
    MarketError, Series, Span,
    calendar::XTAI,
    coverage::candle_coverage,
    session_bars::{BarReceipt, BarValues, aggregate, session_candle},
};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Provenance label of TWSE reports.
const REST: Source = Source::new(Venue::Twse, Transport::Rest);
/// Path of the TWSE monthly per-security daily report.
const STOCK_DAY_PATH: &str = "/rwd/zh/afterTrading/STOCK_DAY";
/// Path of the TWSE holiday schedule.
const HOLIDAY_PATH: &str = "/rwd/zh/holidaySchedule/holidaySchedule";
/// Timeframes built from the daily reports.
const TIMEFRAMES: &[Timeframe] = &[Timeframe::Day, Timeframe::Week, Timeframe::Month];
/// First date whose reports are requested.
const HISTORY_FLOOR: Date = Date::constant(1999, 1, 1);
/// Monthly reports read per call, newest kept.
pub const MAX_MONTHS_PER_CALL: usize = 24;
/// Uncached months one daily-bar call reads.
pub const COLD_MONTHS_PER_DAILY_CALL: usize = 4;
/// Uncached months one weekly or monthly call reads.
pub const COLD_MONTHS_PER_PERIODIC_CALL: usize = 10;
/// An open month's cached report is read again after this long.
const MONTH_TTL_MS: u64 = 30 * 60_000;
/// Re-read interval once today's closed session is missing from a month.
const DUE_MONTH_TTL_MS: u64 = 10 * 60_000;
/// Default delay between live polls of the current month.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(60);
/// Daily bars per weekly bar, used to size a limited history call.
const DAYS_PER_WEEK: u64 = 5;
/// Daily bars per monthly bar, used to size a limited history call.
const DAYS_PER_MONTH: u64 = 23;
/// Names of schedule entries that are sessions rather than closures.
const TRADING_DAY_MARKERS: [&str; 2] = ["開始交易", "最後交易"];

/// Locks `mutex`, recovering the data of a panicked holder.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Parses a Republic of China date `text` such as `1151120` or `115/11/20`
/// (ROC year 115 is 2026); None when malformed.
pub(crate) fn roc_date(text: &str) -> Option<Date> {
    let digits: String = text.trim().chars().filter(|c| *c != '/').collect();
    if digits.len() < 7 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let split = digits.len() - 4;
    let year: i16 = digits[..split].parse().ok()?;
    let month: i8 = digits[split..split + 2].parse().ok()?;
    let day: i8 = digits[split + 2..].parse().ok()?;
    Date::new(year.checked_add(1911)?, month, day).ok()
}

/// Parses a report number `text` with comma groups; None when it is missing
/// (empty, one to four dashes, `X0.00`) or not a number.
pub(crate) fn number(text: &str) -> Option<Decimal> {
    let raw: String = text.chars().filter(|c| *c != ',').collect();
    let raw = raw.trim();
    if matches!(raw, "" | "-" | "--" | "---" | "----" | "X0.00") {
        return None;
    }
    exact_decimal(raw).ok()
}

/// Returns UTC epoch milliseconds of Taipei midnight on `day`.
fn taipei_ms(day: Date) -> Option<u64> {
    let zoned = day
        .to_datetime(jiff::civil::Time::midnight())
        .to_zoned(TimeZone::fixed(Offset::constant(8)))
        .ok()?;
    u64::try_from(zoned.timestamp().as_millisecond()).ok()
}

/// Returns the first day of the month after `year`/`month`.
fn following_month(year: i16, month: i8) -> Option<Date> {
    if month == 12 {
        Date::new(year.checked_add(1)?, 1, 1).ok()
    } else {
        Date::new(year, month + 1, 1).ok()
    }
}

/// Returns whether a monthly report of `year`/`month` read at `read_ms`
/// held the whole month: the read happened on or after the next month's
/// first day in Taipei, so the report can never change.
pub fn month_complete(year: i16, month: i8, read_ms: u64) -> bool {
    match (XTAI.local_day(read_ms), following_month(year, month)) {
        (Some(read), Some(following)) => read >= following,
        _ => false,
    }
}

/// Converts one `STOCK_DAY` month `payload` of the daily `series` to
/// ascending candles at receipt time `now_ms`, final once their session
/// closed. Days without a trade, malformed rows and dates outside the XTAI
/// sessions are skipped; a `stat` other than `OK` gives no rows.
pub(crate) fn parse_stock_day(payload: &Value, series: &Series, now_ms: u64) -> Vec<Candle> {
    if !payload
        .get("stat")
        .and_then(Value::as_str)
        .is_some_and(|stat| stat.eq_ignore_ascii_case("ok"))
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    let rows = payload.get("data").and_then(Value::as_array);
    for row in rows.into_iter().flatten() {
        let Some(cells) = row.as_array() else {
            continue;
        };
        let cell = |index: usize| cells.get(index).and_then(Value::as_str).unwrap_or("");
        let Some(day) = roc_date(cell(0)) else {
            continue;
        };
        let prices: Option<Vec<Decimal>> = (3..=6).map(|index| number(cell(index))).collect();
        let (Some(prices), Some(volume)) = (prices, number(cell(1))) else {
            continue;
        };
        let Some(session) = XTAI.session(day) else {
            continue;
        };
        let mut values = BarValues::ohlcv(prices[0], prices[1], prices[2], prices[3], volume);
        values.quote_turnover = number(cell(2));
        values.trade_count = number(cell(8)).and_then(|count| count.to_u64());
        let receipt = BarReceipt {
            source: REST,
            feed_state: FeedState::Live,
            now_ms,
            is_final: Some(session.close_ms <= now_ms),
        };
        if let Ok(candle) = session_candle(&XTAI, series, session.open_ms, values, receipt) {
            out.push(candle);
        }
    }
    out.sort_by_key(|candle| candle.start_ms);
    out
}

/// Parses the dated entries of a TWSE `holidaySchedule` `payload`
/// (`{stat, data: [["2026-01-01", name, description], ...]}`).
pub(crate) fn parse_holidays(payload: &Value) -> Vec<(Date, String)> {
    let rows = payload.get("data").and_then(Value::as_array);
    rows.into_iter()
        .flatten()
        .filter_map(|row| {
            let day = row.get(0)?.as_str()?.parse().ok()?;
            Some((day, row.get(1)?.as_str()?.to_owned()))
        })
        .collect()
}

/// Selects the weekday closures on or after `today` from holiday-schedule
/// `entries`; first and last trading days are sessions.
pub(crate) fn schedule_closures(entries: &[(Date, String)], today: Date) -> BTreeSet<Date> {
    entries
        .iter()
        .filter(|(day, name)| {
            *day >= today
                && !matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday)
                && !TRADING_DAY_MARKERS
                    .iter()
                    .any(|marker| name.contains(marker))
        })
        .map(|(day, _)| *day)
        .collect()
}

/// Returns the exchange code of `instrument` after checking that it is a
/// TWSE or TPEx stock or ETF; others return InvalidRequest.
fn code(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    let valid = matches!(instrument.venue(), Venue::Twse | Venue::Tpex)
        && matches!(
            instrument.market_type(),
            MarketType::Stock | MarketType::Etf
        )
        && (4..=6).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_digit())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase());
    if valid {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest("invalid Taiwan exchange code"))
    }
}

/// Official exchange origins.
pub struct TaiwanEndpoints {
    /// TWSE origin serving `STOCK_DAY` and the holiday schedule.
    pub twse: String,
    /// TPEx origin serving `tradingStock` and the trading-date schedule.
    pub tpex: String,
}

impl Default for TaiwanEndpoints {
    /// Uses the public official origins, which require no credentials.
    fn default() -> Self {
        Self {
            twse: "https://www.twse.com.tw".into(),
            tpex: "https://www.tpex.org.tw".into(),
        }
    }
}

/// Cache key of one security's monthly report.
type MonthKey = (Venue, String, i16, i8);

/// A cached monthly report.
#[derive(Clone)]
struct Month {
    /// Daily candles of the month.
    bars: Vec<Candle>,
    /// When the report was read, in UTC epoch milliseconds.
    fetched_ms: u64,
}

/// Daily bars of a range with their proven spans and completeness.
struct Daily {
    /// Ascending daily candles in the range.
    bars: Vec<Candle>,
    /// Spans of the months read, each up to the day it was read.
    covered: Vec<Span>,
    /// Whether every month of the range was read.
    complete: bool,
}

/// Report transport, caches and receipt clock shared with live streams.
struct Reports {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured exchange origins.
    endpoints: TaiwanEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Monthly reports by security and month.
    months: Mutex<HashMap<MonthKey, Month>>,
    /// Per-month locks sharing one request among concurrent readers.
    slots: Mutex<HashMap<MonthKey, Arc<tokio::sync::Mutex<()>>>>,
    /// Listing days revealed by TPEx reports.
    listed: Mutex<HashMap<(Venue, String), Date>>,
    /// Taipei date of each venue's last calendar refresh.
    calendar_days: Mutex<HashMap<Venue, Date>>,
    /// Serializes calendar refreshes.
    calendar_lock: tokio::sync::Mutex<()>,
}

/// Serves Taiwan exchange daily, weekly and monthly candles from the
/// official monthly reports and polls the current month for live bars.
pub struct TaiwanExchange {
    /// Report transport shared with live polling streams.
    reports: Arc<Reports>,
    /// Delay between live polls.
    poll_interval: Duration,
}

impl TaiwanExchange {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data with
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: TaiwanEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            reports: Arc::new(Reports {
                http: http::client()?,
                endpoints,
                clock,
                months: Mutex::default(),
                slots: Mutex::default(),
                listed: Mutex::default(),
                calendar_days: Mutex::default(),
                calendar_lock: tokio::sync::Mutex::new(()),
            }),
            poll_interval: DEFAULT_POLL_INTERVAL,
        })
    }

    /// Returns the adapter polling live bars every `interval`.
    #[must_use]
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// Adds the closures newly published by `venue`'s holiday schedules to
    /// the XTAI calendar, once per Taipei day, and returns them. An
    /// unreachable schedule adds nothing and is tried again next call.
    pub async fn refresh_calendar(&self, venue: Venue) -> BTreeSet<Date> {
        self.reports.refresh_calendar(venue).await
    }

    /// Returns a stream polling the current and previous bars of `series`.
    /// A failed poll ends the stream with its error so the market
    /// application backfills and retries.
    fn open(&self, series: Series) -> Result<CandleStream, MarketError> {
        code(&series.instrument)?;
        let reports = self.reports.clone();
        let interval = self.poll_interval;
        Ok(Box::pin(async_stream::try_stream! {
            loop {
                let timeframe = series.timeframe;
                let now = reports.clock.now_ms();
                let current = XTAI.floor(timeframe, now).ok_or(MarketError::Unavailable)?;
                let start = XTAI.shift(timeframe, current, -1).unwrap_or(current);
                let end = XTAI.end_of(timeframe, current).ok_or(MarketError::Unavailable)?;
                let polled = reports
                    .coverage(HistoryWindow { series: series.clone(), from_ms: start, to_ms: end, limit: 2 })
                    .await?;
                for mut candle in polled.candles {
                    candle.feed_state = FeedState::Poll;
                    yield candle;
                }
                tokio::time::sleep(interval).await;
            }
        }))
    }
}

impl Reports {
    /// Requests `path` with `query` from `origin` and decodes its JSON.
    /// Throttles return RateLimited; other failures return Unavailable.
    async fn get_json(
        &self,
        origin: &str,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Value, MarketError> {
        let url = format!("{}{path}", origin.trim_end_matches('/'));
        let reply = http::send(self.http.get(url).query(query), MAX_RESPONSE_BYTES).await?;
        if !(200..300).contains(&reply.status) {
            return Err(MarketError::Unavailable);
        }
        serde_json::from_slice(&reply.body).map_err(|_| MarketError::Unavailable)
    }

    /// Reads the `year`/`month` report of `instrument` from its exchange,
    /// recording a listing day a TPEx report reveals.
    async fn fetch_month(
        &self,
        instrument: &Instrument,
        year: i16,
        month: i8,
    ) -> Result<Vec<Candle>, MarketError> {
        let code = code(instrument)?;
        let series = tpex::daily_series(instrument);
        if instrument.venue() == Venue::Tpex {
            let payload = self
                .get_json(
                    &self.endpoints.tpex,
                    tpex::TRADING_STOCK_PATH,
                    &tpex::month_query(code, year, month),
                )
                .await?;
            let (bars, listed) = tpex::parse_trading_stock(&payload, &series, self.clock.now_ms());
            if let Some(listed) = listed {
                lock(&self.listed)
                    .entry((Venue::Tpex, code.to_owned()))
                    .or_insert(listed);
            }
            return Ok(bars);
        }
        let query = [
            ("date", format!("{year:04}{month:02}01")),
            ("stockNo", code.to_owned()),
            ("response", "json".to_owned()),
        ];
        let payload = self
            .get_json(&self.endpoints.twse, STOCK_DAY_PATH, &query)
            .await?;
        Ok(parse_stock_day(&payload, &series, self.clock.now_ms()))
    }

    /// Returns whether the cached report of `key` is still valid at `now_ms`.
    fn month_cached(&self, key: &MonthKey, now_ms: u64) -> bool {
        let months = lock(&self.months);
        let Some(cached) = months.get(key) else {
            return false;
        };
        if month_complete(key.2, key.3, cached.fetched_ms) {
            return true;
        }
        let ttl = if day_due(cached, now_ms) {
            DUE_MONTH_TTL_MS
        } else {
            MONTH_TTL_MS
        };
        now_ms.saturating_sub(cached.fetched_ms) < ttl
    }

    /// Returns the `year`/`month` report of `instrument`, cached while it
    /// cannot change; concurrent reads of one month share one request.
    async fn month(
        &self,
        instrument: &Instrument,
        year: i16,
        month: i8,
    ) -> Result<Month, MarketError> {
        let key = (
            instrument.venue(),
            instrument.venue_market_id().to_owned(),
            year,
            month,
        );
        let slot = lock(&self.slots).entry(key.clone()).or_default().clone();
        let _held = slot.lock().await;
        if self.month_cached(&key, self.clock.now_ms())
            && let Some(cached) = lock(&self.months).get(&key)
        {
            return Ok(cached.clone());
        }
        let bars = self.fetch_month(instrument, year, month).await?;
        let entry = Month {
            bars,
            fetched_ms: self.clock.now_ms(),
        };
        lock(&self.months).insert(key, entry.clone());
        Ok(entry)
    }

    /// Returns the first date worth reading for a range starting at
    /// `start_ms`: the latest of the range start, the known listing day and
    /// the history floor.
    fn first_day(&self, instrument: &Instrument, start_ms: u64) -> Date {
        let listed = lock(&self.listed)
            .get(&(instrument.venue(), instrument.venue_market_id().to_owned()))
            .copied();
        let floor = listed.map_or(HISTORY_FLOOR, |day| day.max(HISTORY_FLOOR));
        XTAI.local_day(start_ms).map_or(floor, |day| day.max(floor))
    }

    /// Collects the daily bars of `instrument` in `[start_ms, end_ms)`,
    /// newest months first, stopping after `wanted` bars in range or before
    /// the uncached month beyond `cold_budget`.
    async fn daily(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        wanted: Option<u64>,
        cold_budget: usize,
    ) -> Result<Daily, MarketError> {
        let now = self.clock.now_ms();
        let mut first = self.first_day(instrument, start_ms);
        let last = XTAI
            .local_day(end_ms.saturating_sub(1).min(now))
            .ok_or(MarketError::Unavailable)?;
        let mut rows: BTreeMap<u64, Candle> = BTreeMap::new();
        let mut covered = Vec::new();
        let (mut year, mut month) = (last.year(), last.month());
        let (mut months, mut cold) = (0, 0);
        while (year, month) >= (first.year(), first.month()) && months < MAX_MONTHS_PER_CALL {
            let key = (
                instrument.venue(),
                instrument.venue_market_id().to_owned(),
                year,
                month,
            );
            if !self.month_cached(&key, self.clock.now_ms()) {
                if cold >= cold_budget {
                    break;
                }
                cold += 1;
            }
            let report = self.month(instrument, year, month).await?;
            for bar in report.bars {
                rows.insert(bar.start_ms, bar);
            }
            months += 1;
            let following = following_month(year, month).ok_or(MarketError::Unavailable)?;
            let read_on = XTAI
                .local_day(report.fetched_ms)
                .ok_or(MarketError::Unavailable)?;
            let month_start = Date::new(year, month, 1).map_err(|_| MarketError::Unavailable)?;
            if let (Some(low), Some(high)) =
                (taipei_ms(month_start), taipei_ms(following.min(read_on)))
            {
                covered.push((low, high));
            }
            (year, month) = if month > 1 {
                (year, month - 1)
            } else {
                (year - 1, 12)
            };
            // A month read can reveal the listing day (TPEx marks it).
            first = self.first_day(instrument, start_ms);
            if wanted.is_some_and(|wanted| rows.range(start_ms..end_ms).count() as u64 >= wanted) {
                break;
            }
        }
        Ok(Daily {
            bars: rows
                .range(start_ms..end_ms)
                .map(|(_, bar)| bar.clone())
                .collect(),
            covered,
            complete: (year, month) < (first.year(), first.month()),
        })
    }

    /// Returns the candles of `window` and the spans proven complete.
    async fn coverage(&self, window: HistoryWindow) -> Result<CandleCoverage, MarketError> {
        let series = &window.series;
        code(&series.instrument)?;
        let (per_bar, budget) = match series.timeframe {
            Timeframe::Day => (1, COLD_MONTHS_PER_DAILY_CALL),
            Timeframe::Week => (DAYS_PER_WEEK, COLD_MONTHS_PER_PERIODIC_CALL),
            Timeframe::Month => (DAYS_PER_MONTH, COLD_MONTHS_PER_PERIODIC_CALL),
            _ => {
                return Err(MarketError::InvalidRequest(
                    "timeframe is not offered by the venue",
                ));
            }
        };
        if window.to_ms <= window.from_ms {
            return Ok(CandleCoverage {
                complete: true,
                ..CandleCoverage::default()
            });
        }
        self.refresh_calendar(series.instrument.venue()).await;
        let grid = XTAI
            .floor(series.timeframe, window.from_ms)
            .unwrap_or(window.from_ms);
        let daily = self
            .daily(
                &series.instrument,
                grid.min(window.from_ms),
                window.to_ms,
                Some(window.limit.saturating_mul(per_bar)),
                budget,
            )
            .await?;
        let mut rows = daily.bars;
        if series.timeframe != Timeframe::Day {
            let covered_to = rows
                .iter()
                .filter(|bar| bar.is_final)
                .map(|bar| bar.end_ms)
                .max()
                .unwrap_or(0);
            rows = aggregate(
                &rows,
                &XTAI,
                series.timeframe,
                self.clock.now_ms(),
                covered_to,
                None,
            )?;
        }
        Ok(candle_coverage(
            rows,
            window.from_ms,
            window.to_ms,
            Some(window.limit),
            daily.covered,
            daily.complete,
        ))
    }

    /// Adds `venue`'s newly published closures to XTAI once per Taipei day.
    async fn refresh_calendar(&self, venue: Venue) -> BTreeSet<Date> {
        let Some(today) = XTAI.local_day(self.clock.now_ms()) else {
            return BTreeSet::new();
        };
        let _held = self.calendar_lock.lock().await;
        if lock(&self.calendar_days).get(&venue) == Some(&today) {
            return BTreeSet::new();
        }
        let mut closures = BTreeSet::new();
        let mut entries = Vec::new();
        for year in [today.year(), today.year().saturating_add(1)] {
            let result = match venue {
                Venue::Tpex => {
                    let query = [("date", year.to_string()), ("response", "json".to_owned())];
                    self.get_json(&self.endpoints.tpex, tpex::SCHEDULE_PATH, &query)
                        .await
                        .map(|payload| {
                            closures.extend(tpex::schedule_closures(&payload, year, today))
                        })
                }
                _ => {
                    let query = [
                        ("response", "json".to_owned()),
                        ("date", format!("{year}0101")),
                    ];
                    self.get_json(&self.endpoints.twse, HOLIDAY_PATH, &query)
                        .await
                        .map(|payload| entries.extend(parse_holidays(&payload)))
                }
            };
            if result.is_err() {
                return BTreeSet::new();
            }
        }
        closures.extend(schedule_closures(&entries, today));
        let added: BTreeSet<Date> = closures
            .into_iter()
            .filter(|day| XTAI.session(*day).is_some())
            .collect();
        XTAI.add_closures(added.iter().copied());
        lock(&self.calendar_days).insert(venue, today);
        added
    }
}

/// Returns whether today's session has closed by `now_ms` without a row in
/// the `cached` month yet.
fn day_due(cached: &Month, now_ms: u64) -> bool {
    let Some(session) = XTAI.local_day(now_ms).and_then(|day| XTAI.session(day)) else {
        return false;
    };
    now_ms >= session.close_ms
        && cached
            .bars
            .iter()
            .all(|bar| bar.start_ms != session.open_ms)
}

impl MarketDataPort for TaiwanExchange {
    /// Serves TWSE and TPEx stocks and ETFs at 1d, 1w and 1M, polling live bars.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        code(instrument)?;
        Ok(Capabilities {
            timeframes: TIMEFRAMES,
            history_page: 500,
            live: LiveMode::Polling {
                interval: self.poll_interval,
            },
        })
    }

    /// Reports live REST provenance of the series' exchange.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        let source = if series.instrument.venue() == Venue::Tpex {
            tpex::REST
        } else {
            REST
        };
        (FeedState::Live, source)
    }

    /// Returns the candles of `history_coverage`.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move { Ok(self.reports.coverage(window).await?.candles) })
    }

    /// Returns history for `window` with the spans of the months read.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<CandleCoverage, MarketError>> {
        Box::pin(self.reports.coverage(window))
    }

    /// Opens a polling stream for `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(async move { self.open(series) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::Query,
        http::{StatusCode, Uri},
        response::{IntoResponse, Response},
    };
    use futures_util::StreamExt;
    use joseph_market_core::{HistoryQuery, Market};
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Manually advanced test clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the manually set time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Request path and query recorded by the mock exchange.
    type Request = (String, HashMap<String, String>);
    /// Answers a request path and query with JSON, or None for HTTP 404.
    type Responder = Arc<dyn Fn(&str, &HashMap<String, String>) -> Option<Value> + Send + Sync>;

    /// Local stand-in for both exchanges' report origins.
    struct Mock {
        /// HTTP origin of the server.
        origin: String,
        /// Requests received, in order.
        requests: Arc<Mutex<Vec<Request>>>,
    }

    impl Mock {
        /// Returns the recorded `date` parameters of requests to `path`.
        fn dates(&self, path: &str) -> Vec<String> {
            lock(&self.requests)
                .iter()
                .filter(|(seen, _)| seen == path)
                .map(|(_, query)| query.get("date").cloned().unwrap_or_default())
                .collect()
        }
    }

    /// Starts a mock exchange answering with `responder`.
    async fn serve(responder: Responder) -> Mock {
        let requests: Arc<Mutex<Vec<Request>>> = Arc::default();
        let seen = requests.clone();
        let app = Router::new().fallback(
            move |uri: Uri, Query(query): Query<HashMap<String, String>>| {
                let responder = responder.clone();
                let seen = seen.clone();
                async move {
                    lock(&seen).push((uri.path().to_owned(), query.clone()));
                    let answer: Response = match responder(uri.path(), &query) {
                        Some(body) => Json(body).into_response(),
                        None => StatusCode::NOT_FOUND.into_response(),
                    };
                    answer
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Mock { origin, requests }
    }

    /// Answers schedules with no entries and months with `month`.
    fn reports(
        month: impl Fn(&HashMap<String, String>) -> Value + Send + Sync + 'static,
    ) -> Responder {
        Arc::new(
            move |path: &str, query: &HashMap<String, String>| match path {
                HOLIDAY_PATH => Some(json!({"stat": "ok", "data": []})),
                tpex::SCHEDULE_PATH => Some(json!({"stat": "ok", "data": {"html": ""}})),
                STOCK_DAY_PATH | tpex::TRADING_STOCK_PATH => Some(month(query)),
                _ => None,
            },
        )
    }

    /// Builds an adapter over `mock` at Taipei time `now`.
    fn exchange(mock: &Mock, now: &str) -> (TaiwanExchange, Arc<ManualClock>) {
        let clock = Arc::new(ManualClock(AtomicU64::new(tpe(now))));
        let endpoints = TaiwanEndpoints {
            twse: mock.origin.clone(),
            tpex: mock.origin.clone(),
        };
        (
            TaiwanExchange::new(endpoints, clock.clone()).unwrap(),
            clock,
        )
    }

    /// Returns UTC epoch milliseconds of Taipei wall time `text`.
    fn tpe(text: &str) -> u64 {
        let stamp: jiff::Timestamp = format!("{text}+08:00").parse().unwrap();
        u64::try_from(stamp.as_millisecond()).unwrap()
    }

    /// Parses a date literal `text`.
    fn date(text: &str) -> Date {
        text.parse().unwrap()
    }

    /// Parses the TWSE fixture `name` as JSON.
    fn fixture(name: &str) -> Value {
        let text = match name {
            "stock_day_0050" => {
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/twse/stock_day_0050.json"
                )
            }
            "stock_day_2330" => {
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/twse/stock_day_2330.json"
                )
            }
            "holiday_rwd_2026" => {
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/twse/holiday_rwd_2026.json"
                )
            }
            _ => include_str!(
                "../../../joseph-market-engine/fixtures/venues/twse/holiday_rwd_2027.json"
            ),
        };
        serde_json::from_str(text).unwrap()
    }

    /// Returns the daily series of `id`.
    fn daily(id: &str) -> Series {
        tpex::daily_series(&id.parse().unwrap())
    }

    /// Returns the `id` series at `timeframe`.
    fn series(id: &str, timeframe: Timeframe) -> Series {
        Series {
            instrument: id.parse().unwrap(),
            timeframe,
        }
    }

    /// ROC dates and grouped numbers parse; junk is rejected.
    #[test]
    fn dates_and_numbers_parse_twse_formats() {
        assert_eq!(roc_date("1151120"), Some(date("2026-11-20")));
        assert_eq!(roc_date("115/11/02"), Some(date("2026-11-02")));
        assert_eq!(roc_date("11/2"), None);
        assert_eq!(number("41,165,068"), Some(Decimal::from(41_165_068)));
        assert_eq!(number("--"), None);
        assert_eq!(number("X0.00"), None);
        assert_eq!(number("abc"), None);
        assert!(code(&"twse:etf:00679B".parse().unwrap()).is_ok());
        for rejected in [
            "twse:stock:AB12",
            "tpex:perp:6488",
            "binance:spot:BTCUSDT",
            "twse:stock:233",
        ] {
            assert!(code(&rejected.parse().unwrap()).is_err(), "{rejected}");
        }
    }

    /// Trading-day entries, weekends and past dates are not closures.
    #[test]
    fn schedule_closures_keep_trading_days_open() {
        let mut entries = parse_holidays(&fixture("holiday_rwd_2027"));
        entries.extend(parse_holidays(&fixture("holiday_rwd_2026")));
        let closures = schedule_closures(&entries, date("2026-12-01"));
        assert!(
            closures.contains(&date("2027-02-02")),
            "settlement-only day"
        );
        assert!(!closures.contains(&date("2027-01-04")), "開始交易");
        assert!(!closures.contains(&date("2027-02-01")), "最後交易");
        assert!(
            closures
                .iter()
                .all(|day| !matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday))
        );
        assert!(schedule_closures(&entries, date("2030-01-01")).is_empty());
        assert!(parse_holidays(&json!({"stat": "no"})).is_empty());
        assert!(parse_holidays(&json!({"data": [["bad", "x"], [null]]})).is_empty());
    }

    /// A newly announced weekday closure is added to XTAI once a day, and
    /// an unreachable schedule adds nothing.
    #[tokio::test]
    async fn refresh_calendar_adds_new_closures_once_a_day() {
        let typhoon = date("2030-03-05");
        assert!(XTAI.session(typhoon).is_some());
        let rwd = json!({"stat": "ok", "data": [["2030-03-05", "颱風停止上班", ""]]});
        let mock = serve(Arc::new(move |path: &str, _: &HashMap<String, String>| {
            (path == HOLIDAY_PATH).then(|| rwd.clone())
        }))
        .await;
        let (adapter, _) = exchange(&mock, "2030-01-02T09:00");
        assert_eq!(
            adapter.refresh_calendar(Venue::Twse).await,
            BTreeSet::from([typhoon])
        );
        assert!(XTAI.session(typhoon).is_none());
        assert!(adapter.refresh_calendar(Venue::Twse).await.is_empty());
        assert_eq!(mock.dates(HOLIDAY_PATH).len(), 2);
        let down = serve(Arc::new(|_: &str, _: &HashMap<String, String>| None)).await;
        let (unreachable, _) = exchange(&down, "2030-01-02T09:00");
        assert!(unreachable.refresh_calendar(Venue::Tpex).await.is_empty());
        assert!(unreachable.refresh_calendar(Venue::Twse).await.is_empty());
        assert_eq!(lock(&down.requests).len(), 2, "a failed refresh is retried");
    }

    /// A month read before its last day ended may still gain sessions.
    #[test]
    fn month_is_complete_only_after_it_ended() {
        assert!(!month_complete(2026, 9, tpe("2026-09-29T15:00")));
        assert!(!month_complete(2026, 9, tpe("2026-09-30T23:59")));
        assert!(month_complete(2026, 9, tpe("2026-10-01T00:00")));
        assert!(month_complete(2026, 12, tpe("2027-01-01T00:00")));
        assert!(!month_complete(2026, 12, tpe("2026-12-31T20:00")));
    }

    /// A past month read on the 29th is read again; read after its end,
    /// never, on both exchanges.
    #[tokio::test]
    async fn month_read_on_its_29th_is_read_again_later() {
        for (id, path, stat) in [
            ("twse:stock:2330", STOCK_DAY_PATH, "OK"),
            ("tpex:stock:6488", tpex::TRADING_STOCK_PATH, "ok"),
        ] {
            let mock = serve(reports(move |_| json!({"stat": stat, "data": []}))).await;
            let (adapter, clock) = exchange(&mock, "2026-09-29T15:00");
            let instrument: Instrument = id.parse().unwrap();
            adapter.reports.month(&instrument, 2026, 9).await.unwrap();
            clock.0.fetch_add(2 * 86_400_000, Ordering::SeqCst);
            adapter.reports.month(&instrument, 2026, 9).await.unwrap();
            assert_eq!(mock.dates(path).len(), 2, "{id}: read before its end");
            clock.0.fetch_add(40 * 86_400_000, Ordering::SeqCst);
            adapter.reports.month(&instrument, 2026, 9).await.unwrap();
            assert_eq!(mock.dates(path).len(), 2, "{id}: complete as of its read");
        }
    }

    /// A cold call reads the newest months within budget; repeats go older,
    /// and concurrent reads of one month share one request.
    #[tokio::test]
    async fn cold_daily_history_reads_a_few_months_per_call() {
        let mock = serve(reports(|_| json!({"stat": "OK", "data": []}))).await;
        // A Saturday: no session today.
        let (adapter, clock) = exchange(&mock, "2026-11-28T15:00");
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        let (start, end) = (tpe("2024-11-01T00:00"), clock.now_ms());
        let budget = COLD_MONTHS_PER_DAILY_CALL;
        let (first, second) = tokio::join!(
            adapter.reports.daily(&instrument, start, end, None, budget),
            adapter.reports.daily(&instrument, start, end, None, budget)
        );
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!(
            mock.dates(STOCK_DAY_PATH),
            ["20261101", "20261001", "20260901", "20260801"]
        );
        assert!(!first.complete && !second.complete);
        assert_eq!(first.covered.last().unwrap().0, tpe("2026-08-01T00:00"));
        assert_eq!(
            first.covered[0],
            (tpe("2026-11-01T00:00"), tpe("2026-11-28T00:00"))
        );
        let third = adapter
            .reports
            .daily(&instrument, start, end, None, budget)
            .await
            .unwrap();
        assert_eq!(mock.dates(STOCK_DAY_PATH).len(), 2 * budget);
        assert!(!third.complete);
        assert_eq!(third.covered.last().unwrap().0, tpe("2026-04-01T00:00"));
    }

    /// Parses the recorded STOCK_DAY months exactly and raw.
    #[test]
    fn parses_recorded_stock_day_months() {
        let now = tpe("2026-11-23T12:00");
        let bars = parse_stock_day(&fixture("stock_day_2330"), &daily("twse:stock:2330"), now);
        assert_eq!(bars.len(), 15);
        let last = bars.last().unwrap();
        assert_eq!(last.start_ms, tpe("2026-11-20T09:00"));
        assert_eq!(last.end_ms, tpe("2026-11-20T13:30"));
        assert_eq!(
            (last.open, last.high, last.low, last.close),
            (
                Decimal::from(2_035),
                Decimal::from(2_060),
                Decimal::from(1_970),
                Decimal::from(2_000)
            )
        );
        assert_eq!(last.base_volume, Decimal::from(88_179_393));
        assert_eq!(
            last.quote_turnover,
            Some(Decimal::from(177_284_650_683_u64))
        );
        assert_eq!(last.trade_count, Some(823_096));
        assert!(bars.iter().all(|bar| bar.is_final));
        assert_eq!(last.source.to_string(), "twse.rest");
        let etf = parse_stock_day(&fixture("stock_day_0050"), &daily("twse:etf:0050"), now);
        assert_eq!(
            etf.last().unwrap().close,
            "84.45".parse::<Decimal>().unwrap()
        );
        assert!(
            parse_stock_day(
                &json!({"stat": "很抱歉，沒有符合條件的資料!"}),
                &daily("twse:stock:2330"),
                now
            )
            .is_empty()
        );
    }

    /// Days without a trade and non-sessions are skipped, not zero-filled.
    #[test]
    fn no_trade_days_are_skipped() {
        let payload = json!({"stat": "OK", "data": [
            ["115/11/19", "0", "0", "--", "--", "--", "--", " 0.00", "0", ""],
            ["115/11/20", "1,000", "100,000", "100.00", "101.00", "99.00", "100.50", "+0.50", "10", ""],
            ["115/11/21", "1,000", "100,000", "100.00", "101.00", "99.00", "100.50", "+0.50", "10", ""]
        ]});
        let bars = parse_stock_day(&payload, &daily("twse:stock:2330"), tpe("2026-11-20T12:00"));
        assert_eq!(bars.len(), 1, "11/21 is a Saturday");
        assert!(!bars[0].is_final, "today's session has not closed");
    }

    /// The 0050 split stays a raw price jump with unchanged volumes: the
    /// official reports carry no adjustment.
    #[tokio::test]
    async fn the_0050_split_stays_a_raw_jump() {
        let june = json!({"stat": "OK", "data": [
            ["114/06/10", "10", "1,886", "188.65", "188.65", "188.65", "188.65", "0", "1", ""],
            ["114/06/18", "10", "475", "47.50", "47.50", "47.50", "47.50", "0", "1", ""]
        ]});
        let mock = serve(reports(move |_| june.clone())).await;
        let (adapter, _) = exchange(&mock, "2026-11-25T13:35");
        let series = series("twse:etf:0050", Timeframe::Day);
        assert_eq!(
            adapter.price_adjustment(&series),
            joseph_contracts::PriceAdjustment::Raw
        );
        assert!(adapter.price_basis(&series.instrument, 0, 1).is_none());
        let window = HistoryWindow {
            series,
            from_ms: tpe("2025-06-10T00:00"),
            to_ms: tpe("2025-06-19T00:00"),
            limit: 10,
        };
        let fetched = adapter.history_coverage(window).await.unwrap();
        let [before, after] = fetched.candles.as_slice() else {
            panic!("two bars expected");
        };
        assert!(after.open / before.close < "0.3".parse::<Decimal>().unwrap());
        assert_eq!(before.base_volume, after.base_volume);
        assert!(fetched.complete);
        assert_eq!(
            fetched.covered,
            [(tpe("2025-06-10T00:00"), tpe("2025-06-19T00:00"))]
        );
    }

    /// Weekly and monthly bars aggregate the TPEx sessions of the month.
    #[tokio::test]
    async fn weekly_and_monthly_bars_aggregate_sessions() {
        let payload: Value = serde_json::from_str(include_str!(
            "../../../joseph-market-engine/fixtures/venues/tpex/trading_stock_6488.json"
        ))
        .unwrap();
        let mock = serve(reports(move |query| {
            if query.get("date").map(String::as_str) == Some("2026/11/01") {
                payload.clone()
            } else {
                json!({"stat": "ok", "tables": []})
            }
        }))
        .await;
        let (adapter, _) = exchange(&mock, "2026-11-28T10:00");
        let days = adapter
            .history(HistoryWindow {
                series: series("tpex:stock:6488", Timeframe::Day),
                from_ms: tpe("2026-11-01T00:00"),
                to_ms: tpe("2026-12-01T00:00"),
                limit: 40,
            })
            .await
            .unwrap();
        let weeks = adapter
            .history(HistoryWindow {
                series: series("tpex:stock:6488", Timeframe::Week),
                from_ms: tpe("2026-11-02T00:00"),
                to_ms: tpe("2026-12-01T00:00"),
                limit: 10,
            })
            .await
            .unwrap();
        assert_eq!(weeks[0].start_ms, tpe("2026-11-02T09:00"));
        assert_eq!(weeks[0].end_ms, tpe("2026-11-06T13:30"));
        assert_eq!(weeks[0].open, days[0].open);
        assert_eq!(weeks[0].close, days[4].close);
        let week_volume: Decimal = days[..5].iter().map(|bar| bar.base_volume).sum();
        assert_eq!(weeks[0].base_volume, week_volume);
        let months = adapter
            .history(HistoryWindow {
                series: series("tpex:stock:6488", Timeframe::Month),
                from_ms: tpe("2026-11-01T00:00"),
                to_ms: tpe("2026-12-01T00:00"),
                limit: 1,
            })
            .await
            .unwrap();
        assert_eq!(months.len(), 1);
        assert_eq!(
            months[0].high,
            days.iter().map(|bar| bar.high).max().unwrap()
        );
        assert!(!months[0].is_final, "November has sessions left");
    }

    /// Through the market application: weekends and holidays are no gaps,
    /// quiet read months are no gaps, unread months stay reported gaps, and
    /// intraday timeframes are rejected.
    #[tokio::test]
    async fn market_reports_only_unread_months_as_gaps() {
        let november = fixture("stock_day_2330");
        let mock = serve(reports(move |query| {
            if query.get("date").map(String::as_str) == Some("20261101") {
                november.clone()
            } else {
                json!({"stat": "OK", "data": []})
            }
        }))
        .await;
        // Saturday after the fixture's last session.
        let (adapter, clock) = exchange(&mock, "2026-11-21T10:00");
        let market = Market::new(Arc::new(adapter), clock);
        let batch = market
            .history(
                series("twse:stock:2330", Timeframe::Day),
                HistoryQuery {
                    from_ms: Some(tpe("2026-01-01T00:00")),
                    to_ms: Some(tpe("2026-11-21T00:00")),
                    limit: Some(500),
                },
            )
            .await
            .unwrap();
        assert_eq!(batch.candles.len(), 15);
        assert_eq!(batch.source.to_string(), "twse.rest");
        let gaps: Vec<(u64, u64)> = batch
            .gaps
            .iter()
            .map(|gap| (gap.from_ms, gap.to_ms))
            .collect();
        let first_session = XTAI.ceil(Timeframe::Day, tpe("2026-01-01T00:00")).unwrap();
        let august = XTAI.ceil(Timeframe::Day, tpe("2026-08-01T00:00")).unwrap();
        assert_eq!(gaps, [(first_session, august)], "Jan-Jul were not read");
        assert_eq!(
            mock.dates(STOCK_DAY_PATH)[..4],
            ["20261101", "20261001", "20260901", "20260801"]
        );
        assert!(matches!(
            market
                .history(
                    series("twse:stock:2330", Timeframe::Hour),
                    HistoryQuery::default()
                )
                .await,
            Err(MarketError::InvalidRequest(_))
        ));
    }

    /// The live stream polls the current month and labels bars as polled.
    #[tokio::test]
    async fn live_polling_labels_current_bars() {
        let november = fixture("stock_day_2330");
        let mock = serve(reports(move |_| november.clone())).await;
        let (adapter, _) = exchange(&mock, "2026-11-20T15:00");
        let adapter = adapter.with_poll_interval(Duration::from_millis(10));
        let mut stream = adapter
            .connect(series("twse:stock:2330", Timeframe::Day))
            .await
            .unwrap();
        let polled = stream.next().await.unwrap().unwrap();
        assert_eq!(polled.feed_state, FeedState::Poll);
        assert!(polled.start_ms >= tpe("2026-11-19T09:00"));
    }
}
