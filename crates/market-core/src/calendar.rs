// SPDX-License-Identifier: MIT
//! Exchange session calendars and session-aware bar boundaries.
//!
//! Crypto venues trade around the clock and keep the UTC grid of
//! [`Timeframe`]. Exchange-listed instruments trade in sessions with
//! holidays, early closes and time zones, as the Python service models them:
//!
//! * Intraday bars start at the session open and repeat every timeframe
//!   until the close; the last bar of a session is cut short at the close (a
//!   1h NYSE bar opens at 09:30, 10:30, ... 15:30).
//! * A daily bar is one session `[open, close)`.
//! * A weekly bar spans the sessions of one ISO week, and a monthly bar the
//!   sessions of one calendar month, in the exchange's time zone.
//!
//! Time between sessions belongs to no bar and is never a gap. `floor` of a
//! time between sessions returns the last bar that started before it.
//! XTAI (TWSE and TPEx) and USBOND (Treasury publication days) follow the
//! generated tables in `calendar_data`, copied from the Python service. XNSE
//! (NSE India) follows the observed table that
//! `tools/generate_xnse_calendar.py` writes; it has no Python counterpart.

use jiff::{
    Timestamp,
    civil::{Date, Time, Weekday},
    tz::{Offset, TimeZone},
};
use joseph_contracts::{Instrument, MarketType, Timeframe, Venue};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    sync::{LazyLock, RwLock},
};

/// Days searched for a neighbouring session before giving up; far longer than
/// any real run of closed days.
const MAX_SCAN_DAYS: usize = 60;
/// Prints up to this long after a TWSE close belong to the last bar.
const XTAI_CLOSE_GRACE_MS: u64 = 60_000;

/// New York time zone under the US daylight-saving rules in force since 2007.
static NEW_YORK_2007: LazyLock<TimeZone> = LazyLock::new(|| {
    TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").expect("the POSIX time zone literal is valid")
});
/// New York time zone under the US daylight-saving rules of 1987 to 2006.
static NEW_YORK_1987: LazyLock<TimeZone> = LazyLock::new(|| {
    TimeZone::posix("EST5EDT,M4.1.0,M10.5.0").expect("the POSIX time zone literal is valid")
});
/// Taipei time, UTC+8 without daylight saving since 1979.
static TAIPEI: LazyLock<TimeZone> = LazyLock::new(|| TimeZone::fixed(Offset::constant(8)));
/// India Standard Time, UTC+05:30 without daylight saving.
static KOLKATA: LazyLock<TimeZone> = LazyLock::new(|| {
    TimeZone::fixed(Offset::from_seconds(19_800).expect("UTC+05:30 is a valid offset"))
});

/// NYSE and Nasdaq regular trading hours with early closes.
pub static XNYS: LazyLock<ExchangeCalendar> = LazyLock::new(|| ExchangeCalendar {
    id: CalendarId::Xnys,
    zone: Zone::NewYork,
    open: Time::constant(9, 30, 0, 0),
    close: Time::constant(16, 0, 0, 0),
    rule: Rule::Nyse,
    table: None,
    first_day: Date::constant(1990, 1, 2),
    close_grace_ms: 0,
    extra_closures: RwLock::default(),
});

/// Taiwan Stock Exchange regular session, shared by TPEx.
pub static XTAI: LazyLock<ExchangeCalendar> = LazyLock::new(|| {
    let table = Table::parse(include_str!("../calendar_data/xtai.json"));
    ExchangeCalendar {
        id: CalendarId::Xtai,
        zone: Zone::Taipei,
        open: Time::constant(9, 0, 0, 0),
        close: Time::constant(13, 30, 0, 0),
        rule: Rule::Table,
        first_day: table.first_day,
        table: Some(table),
        close_grace_ms: XTAI_CLOSE_GRACE_MS,
        extra_closures: RwLock::default(),
    }
});

/// National Stock Exchange of India regular session, 09:15-15:30 Asia/Kolkata.
/// Muhurat evening sessions are not modeled.
pub static XNSE: LazyLock<ExchangeCalendar> = LazyLock::new(|| {
    let table = Table::parse(include_str!("../calendar_data/xnse.json"));
    ExchangeCalendar {
        id: CalendarId::Xnse,
        zone: Zone::Kolkata,
        open: Time::constant(9, 15, 0, 0),
        close: Time::constant(15, 30, 0, 0),
        rule: Rule::Table,
        first_day: table.first_day,
        table: Some(table),
        close_grace_ms: 0,
        extra_closures: RwLock::default(),
    }
});

/// US Treasury market: the days Treasury publishes its par yield curve.
pub static USBOND: LazyLock<ExchangeCalendar> = LazyLock::new(|| {
    let table = Table::parse(include_str!("../calendar_data/usbond.json"));
    ExchangeCalendar {
        id: CalendarId::Usbond,
        zone: Zone::NewYork,
        open: Time::constant(8, 0, 0, 0),
        close: Time::constant(17, 0, 0, 0),
        rule: Rule::Bond,
        first_day: table.first_day,
        table: Some(table),
        close_grace_ms: 0,
        extra_closures: RwLock::default(),
    }
});

/// Session calendar identifiers of the contract `CalendarId`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CalendarId {
    /// Always open with UTC-aligned bars (crypto venues, DEMO).
    Continuous,
    /// Taiwan Stock Exchange regular session, 09:00-13:30 Asia/Taipei.
    Xtai,
    /// NYSE and Nasdaq regular session, 09:30-16:00 America/New_York.
    Xnys,
    /// US Treasury market business days, 08:00-17:00 America/New_York.
    Usbond,
    /// National Stock Exchange of India regular session, 09:15-15:30
    /// Asia/Kolkata.
    Xnse,
}

impl CalendarId {
    /// Returns the contract token of this calendar.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Continuous => "24x7",
            Self::Xtai => "XTAI",
            Self::Xnys => "XNYS",
            Self::Usbond => "USBOND",
            Self::Xnse => "XNSE",
        }
    }
}

/// One trading session of the contract `TradingSession`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Session {
    /// Exchange-local trading date.
    pub day: Date,
    /// Session open in UTC epoch milliseconds.
    pub open_ms: u64,
    /// Exclusive session close in UTC epoch milliseconds.
    pub close_ms: u64,
}

/// Exchange time zone.
#[derive(Clone, Copy, Debug)]
enum Zone {
    /// Asia/Taipei.
    Taipei,
    /// America/New_York.
    NewYork,
    /// Asia/Kolkata.
    Kolkata,
}

impl Zone {
    /// Returns the time zone rules in force during `year`.
    fn rules(self, year: i16) -> &'static TimeZone {
        match self {
            Self::Taipei => &TAIPEI,
            Self::Kolkata => &KOLKATA,
            Self::NewYork if year >= 2007 => &NEW_YORK_2007,
            Self::NewYork => &NEW_YORK_1987,
        }
    }
}

/// Weekday closure rule of a calendar.
#[derive(Clone, Copy, Debug)]
enum Rule {
    /// NYSE holidays and special closures.
    Nyse,
    /// The closures of the generated table only.
    Table,
    /// The observed table, then the SIFMA-style bond holidays.
    Bond,
}

/// Closures and weekend sessions loaded from a generated table.
#[derive(Debug)]
struct Table {
    /// First date of the record.
    first_day: Date,
    /// Weekdays without a session.
    closures: BTreeSet<Date>,
    /// Saturdays and Sundays that traded.
    weekend_sessions: BTreeSet<Date>,
    /// Last date the table covers, observed or scheduled.
    covered_through: Date,
}

/// Generated calendar table as stored in `calendar_data`.
#[derive(Deserialize)]
struct RawTable {
    /// First observed date.
    observed_from: Date,
    /// Last observed date.
    observed_through: Date,
    /// Last date of the published schedule.
    scheduled_through: Date,
    /// Weekdays without a session.
    closures: Vec<Date>,
    /// Weekend dates that traded.
    weekend_sessions: Vec<Date>,
}

impl Table {
    /// Parses the embedded table `text`, which the build ships verbatim.
    fn parse(text: &str) -> Self {
        let raw: RawTable =
            serde_json::from_str(text).expect("the embedded calendar table is valid JSON");
        Self {
            first_day: raw.observed_from,
            closures: raw.closures.into_iter().collect(),
            weekend_sessions: raw.weekend_sessions.into_iter().collect(),
            covered_through: raw.observed_through.max(raw.scheduled_through),
        }
    }
}

/// Session calendar of an exchange with holidays and early closes.
#[derive(Debug)]
pub struct ExchangeCalendar {
    /// Calendar identifier.
    id: CalendarId,
    /// Exchange time zone.
    zone: Zone,
    /// Regular local open.
    open: Time,
    /// Regular local close.
    close: Time,
    /// Weekday closure rule.
    rule: Rule,
    /// Generated closure table, if the rule uses one.
    table: Option<Table>,
    /// First local date with sessions.
    first_day: Date,
    /// Prints up to this long after a close belong to the session's last bar.
    close_grace_ms: u64,
    /// Closures announced at runtime, such as a typhoon day.
    extra_closures: RwLock<BTreeSet<Date>>,
}

/// Returns the bar length of an intraday `timeframe`, or None for 1d, 1w and 1M.
pub const fn intraday_ms(timeframe: Timeframe) -> Option<u64> {
    Some(match timeframe {
        Timeframe::Minute => 60_000,
        Timeframe::ThreeMinutes => 180_000,
        Timeframe::FiveMinutes => 300_000,
        Timeframe::FifteenMinutes => 900_000,
        Timeframe::ThirtyMinutes => 1_800_000,
        Timeframe::Hour => 3_600_000,
        Timeframe::TwoHours => 7_200_000,
        Timeframe::FourHours => 14_400_000,
        Timeframe::SixHours => 21_600_000,
        Timeframe::EightHours => 28_800_000,
        Timeframe::TwelveHours => 43_200_000,
        Timeframe::Day | Timeframe::Week | Timeframe::Month => return None,
    })
}

/// Returns the rank of `timeframe` from shortest to longest.
fn rank(timeframe: Timeframe) -> usize {
    Timeframe::ALL
        .iter()
        .position(|candidate| *candidate == timeframe)
        .unwrap_or(usize::MAX)
}

/// Returns the calendar of `instrument`, or None for a continuous market.
/// DEMO stocks and ETFs follow NYSE, as in the Python service.
pub fn for_instrument(instrument: &Instrument) -> Option<&'static ExchangeCalendar> {
    match instrument.venue() {
        Venue::Twse | Venue::Tpex => Some(&XTAI),
        Venue::Nasdaq | Venue::Nyse | Venue::Cboe => Some(&XNYS),
        Venue::Treasury => Some(&USBOND),
        Venue::Nse => Some(&XNSE),
        Venue::Mock
            if matches!(
                instrument.market_type(),
                MarketType::Stock | MarketType::Etf
            ) =>
        {
            Some(&XNYS)
        }
        _ => None,
    }
}

/// Returns the number of intraday bars of `length_ms` in `session`, the last
/// possibly short.
fn bar_count(length_ms: u64, session: &Session) -> u64 {
    (session.close_ms - session.open_ms).div_ceil(length_ms)
}

/// Returns the grouping key of the periodic bar of `day` at `timeframe`.
fn period_key(timeframe: Timeframe, day: Date) -> (i16, i8, i8) {
    match timeframe {
        Timeframe::Week => {
            let week = day.iso_week_date();
            (week.year(), week.week(), 0)
        }
        Timeframe::Month => (day.year(), day.month(), 0),
        _ => (day.year(), day.month(), day.day()),
    }
}

impl ExchangeCalendar {
    /// Returns the calendar identifier.
    pub const fn id(&self) -> CalendarId {
        self.id
    }

    /// Returns how long after a close prints still belong to the last bar.
    pub const fn close_grace_ms(&self) -> u64 {
        self.close_grace_ms
    }

    /// Returns the first local date the calendar covers.
    pub const fn first_day(&self) -> Date {
        self.first_day
    }

    /// Adds closures announced at runtime for the local dates in `days`.
    pub fn add_closures(&self, days: impl IntoIterator<Item = Date>) {
        let mut extra = self
            .extra_closures
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        extra.extend(days);
    }

    /// Returns whether weekday `day` has no session under the closure rule.
    fn closed(&self, day: Date) -> bool {
        let table = self.table.as_ref();
        match self.rule {
            Rule::Nyse => nyse_closed(day),
            Rule::Table => table.is_some_and(|table| table.closures.contains(&day)),
            Rule::Bond => match table {
                Some(table) if day <= table.covered_through => table.closures.contains(&day),
                _ => bond_holidays(day.year()).contains(&day),
            },
        }
    }

    /// Returns the local close of a shortened session on `day`, if any.
    fn early_close(&self, day: Date) -> Option<Time> {
        if !matches!(self.rule, Rule::Nyse) {
            return None;
        }
        let one_pm = Time::constant(13, 0, 0, 0);
        let thanksgiving = nth_weekday(day.year(), 11, Weekday::Thursday, 4)?;
        if thanksgiving.tomorrow().ok() == Some(day) {
            return Some(one_pm);
        }
        let short_eve = matches!((day.month(), day.day()), (7, 3) | (12, 24));
        (short_eve && day.weekday().to_monday_zero_offset() <= 3).then_some(one_pm)
    }

    /// Converts the local wall time `at` on `day` to UTC epoch milliseconds.
    fn local_ms(&self, day: Date, at: Time) -> Option<u64> {
        let zoned = day
            .to_datetime(at)
            .to_zoned(self.zone.rules(day.year()).clone())
            .ok()?;
        u64::try_from(zoned.timestamp().as_millisecond()).ok()
    }

    /// Returns the exchange-local date of UTC epoch `ts_ms`.
    pub fn local_day(&self, ts_ms: u64) -> Option<Date> {
        let time = Timestamp::from_millisecond(i64::try_from(ts_ms).ok()?).ok()?;
        let year = time.to_zoned(TimeZone::UTC).year();
        Some(time.to_zoned(self.zone.rules(year).clone()).date())
    }

    /// Returns the UTC epoch milliseconds of exchange-local midnight on the
    /// date containing `ts_ms`, including before the open and on weekends.
    pub fn local_midnight(&self, ts_ms: u64) -> Option<u64> {
        self.local_ms(self.local_day(ts_ms)?, Time::midnight())
    }

    /// Returns the session on local date `day`, or None when closed.
    pub fn session(&self, day: Date) -> Option<Session> {
        let weekend = matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday);
        let trades = if weekend {
            self.table
                .as_ref()
                .is_some_and(|table| table.weekend_sessions.contains(&day))
        } else {
            !self.closed(day)
        };
        let announced = self
            .extra_closures
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&day);
        if day < self.first_day || !trades || announced {
            return None;
        }
        let close = self.early_close(day).unwrap_or(self.close);
        Some(Session {
            day,
            open_ms: self.local_ms(day, self.open)?,
            close_ms: self.local_ms(day, close)?,
        })
    }

    /// Returns the latest session that opened at or before `ts_ms`, or None
    /// before the calendar's first session.
    pub fn session_at_or_before(&self, ts_ms: u64) -> Option<Session> {
        let mut day = self.local_day(ts_ms)?;
        for _ in 0..MAX_SCAN_DAYS {
            if day < self.first_day {
                return None;
            }
            if let Some(found) = self.session(day).filter(|found| found.open_ms <= ts_ms) {
                return Some(found);
            }
            day = day.yesterday().ok()?;
        }
        None
    }

    /// Returns the session after `current`, or None beyond the scan window.
    pub fn next_session(&self, current: &Session) -> Option<Session> {
        let mut day = current.day;
        for _ in 0..MAX_SCAN_DAYS {
            day = day.tomorrow().ok()?;
            if let Some(found) = self.session(day) {
                return Some(found);
            }
        }
        None
    }

    /// Returns the session before `current`, or None before the first one.
    pub fn previous_session(&self, current: &Session) -> Option<Session> {
        let mut day = current.day;
        for _ in 0..MAX_SCAN_DAYS {
            day = day.yesterday().ok()?;
            if day < self.first_day {
                return None;
            }
            if let Some(found) = self.session(day) {
                return Some(found);
            }
        }
        None
    }

    /// Returns the session containing `ts_ms` or the next one.
    fn first_session_from(&self, ts_ms: u64) -> Option<Session> {
        match self.session_at_or_before(ts_ms) {
            Some(found) if ts_ms < found.close_ms => Some(found),
            Some(found) => self.next_session(&found),
            None => {
                let mut day = self.local_day(ts_ms)?.max(self.first_day);
                for _ in 0..MAX_SCAN_DAYS {
                    if let Some(found) = self.session(day) {
                        return Some(found);
                    }
                    day = day.tomorrow().ok()?;
                }
                None
            }
        }
    }

    /// Returns whether the market is in session at `ts_ms`.
    pub fn is_open(&self, ts_ms: u64) -> bool {
        self.session_at_or_before(ts_ms)
            .is_some_and(|found| ts_ms < found.close_ms)
    }

    /// Lists the sessions overlapping `[from_ms, to_ms)` in time order.
    pub fn sessions(&self, from_ms: u64, to_ms: u64) -> Vec<Session> {
        let mut result = Vec::new();
        if to_ms <= from_ms {
            return result;
        }
        let mut current = self.first_session_from(from_ms);
        while let Some(found) = current.filter(|found| found.open_ms < to_ms) {
            current = self.next_session(&found);
            result.push(found);
        }
        result
    }

    /// Returns whether bars of `small` nest exactly in `big` bars.
    pub fn contains(&self, big: Timeframe, small: Timeframe) -> bool {
        if rank(small) >= rank(big) {
            return false;
        }
        match (intraday_ms(big), intraday_ms(small)) {
            (Some(big_ms), Some(small_ms)) => big_ms % small_ms == 0,
            _ => !(big == Timeframe::Month && small == Timeframe::Week),
        }
    }

    /// Returns the first session of the periodic `timeframe` bar of `session`.
    fn period_first(&self, timeframe: Timeframe, session: Session) -> Session {
        if timeframe == Timeframe::Day {
            return session;
        }
        let key = period_key(timeframe, session.day);
        let mut current = session;
        loop {
            match self.previous_session(&current) {
                Some(previous) if period_key(timeframe, previous.day) == key => current = previous,
                _ => break,
            }
        }
        current
    }

    /// Returns the last session of the periodic `timeframe` bar of `session`,
    /// or None when the scan window ends inside the bar.
    fn period_last(&self, timeframe: Timeframe, session: Session) -> Option<Session> {
        if timeframe == Timeframe::Day {
            return Some(session);
        }
        let key = period_key(timeframe, session.day);
        let mut current = session;
        loop {
            let following = self.next_session(&current)?;
            if period_key(timeframe, following.day) != key {
                break;
            }
            current = following;
        }
        Some(current)
    }

    /// Returns the start of the `timeframe` bar at or before `ts_ms`, or None
    /// before the first session.
    pub fn floor(&self, timeframe: Timeframe, ts_ms: u64) -> Option<u64> {
        let found = self.session_at_or_before(ts_ms)?;
        let Some(length) = intraday_ms(timeframe) else {
            return Some(self.period_first(timeframe, found).open_ms);
        };
        // Any time from the close until the next open falls in the last bar.
        let index = ((ts_ms - found.open_ms) / length).min(bar_count(length, &found) - 1);
        Some(found.open_ms + index * length)
    }

    /// Returns the session and bar index of the first `timeframe` bar
    /// starting at or after `ts_ms`.
    fn ceil_bar(&self, timeframe: Timeframe, ts_ms: u64) -> Option<(Session, u64)> {
        let found = self.first_session_from(ts_ms)?;
        let Some(length) = intraday_ms(timeframe) else {
            let first = self.period_first(timeframe, found);
            if first.open_ms >= ts_ms {
                return Some((first, 0));
            }
            let last = self.period_last(timeframe, found)?;
            return Some((self.next_session(&last)?, 0));
        };
        if ts_ms <= found.open_ms {
            return Some((found, 0));
        }
        let index = (ts_ms - found.open_ms).div_ceil(length);
        if index < bar_count(length, &found) {
            Some((found, index))
        } else {
            Some((self.next_session(&found)?, 0))
        }
    }

    /// Returns the first `timeframe` bar start at or after `ts_ms`.
    pub fn ceil(&self, timeframe: Timeframe, ts_ms: u64) -> Option<u64> {
        self.shift(timeframe, ts_ms, 0)
    }

    /// Returns the exclusive end of the `timeframe` bar starting at `start_ms`.
    pub fn end_of(&self, timeframe: Timeframe, start_ms: u64) -> Option<u64> {
        let found = self.session_at_or_before(start_ms)?;
        match intraday_ms(timeframe) {
            Some(length) => Some((start_ms + length).min(found.close_ms)),
            None => Some(self.period_last(timeframe, found)?.close_ms),
        }
    }

    /// Moves `start_ms` by `bars` bars of `timeframe`; any other time counts
    /// from the first bar start at or after it. Returns None when the move
    /// leaves the calendar's coverage.
    pub fn shift(&self, timeframe: Timeframe, start_ms: u64, bars: i64) -> Option<u64> {
        let (mut current, index) = self.ceil_bar(timeframe, start_ms)?;
        let Some(length) = intraday_ms(timeframe) else {
            for _ in 0..bars.max(0) {
                current = self.next_session(&self.period_last(timeframe, current)?)?;
            }
            for _ in 0..bars.min(0).unsigned_abs() {
                current = self.period_first(timeframe, self.previous_session(&current)?);
            }
            return Some(current.open_ms);
        };
        let mut index = i64::try_from(index).ok()?.checked_add(bars)?;
        loop {
            let count = i64::try_from(bar_count(length, &current)).ok()?;
            if index < count {
                break;
            }
            index -= count;
            current = self.next_session(&current)?;
        }
        while index < 0 {
            current = self.previous_session(&current)?;
            index += i64::try_from(bar_count(length, &current)).ok()?;
        }
        Some(current.open_ms + u64::try_from(index).ok()? * length)
    }

    /// Counts the `timeframe` bar starts in `[start_ms, end_ms)`.
    pub fn bars_between(&self, timeframe: Timeframe, start_ms: u64, end_ms: u64) -> u64 {
        if end_ms <= start_ms {
            return 0;
        }
        let mut total = 0;
        let Some(step) = intraday_ms(timeframe) else {
            let mut current = self.ceil_bar(timeframe, start_ms).map(|(found, _)| found);
            while let Some(found) = current.filter(|found| found.open_ms < end_ms) {
                total += 1;
                current = self
                    .period_last(timeframe, found)
                    .and_then(|last| self.next_session(&last));
            }
            return total;
        };
        let mut current = self.first_session_from(start_ms);
        while let Some(found) = current.filter(|found| found.open_ms < end_ms) {
            let count = bar_count(step, &found);
            let low = start_ms.max(found.open_ms) - found.open_ms;
            let high = (end_ms - found.open_ms).min(count * step);
            let first = low.div_ceil(step);
            let last = high.div_ceil(step);
            total += last.min(count).saturating_sub(first);
            current = self.next_session(&found);
        }
        total
    }

    /// Returns whether `ts_ms` is exactly a `timeframe` bar start.
    pub fn is_aligned(&self, timeframe: Timeframe, ts_ms: u64) -> bool {
        self.floor(timeframe, ts_ms) == Some(ts_ms)
    }

    /// Returns the start of the newest `timeframe` bar fully closed at
    /// `as_of_ms`, or None when there is none.
    pub fn last_closed_start(&self, timeframe: Timeframe, as_of_ms: u64) -> Option<u64> {
        let start = self.floor(timeframe, as_of_ms)?;
        if self.end_of(timeframe, start)? <= as_of_ms {
            return Some(start);
        }
        self.shift(timeframe, start, -1)
    }

    /// Returns the exclusive end of the newest `timeframe` bar closed at
    /// `now_ms` and its start, or zero and None before the first bar.
    pub fn closed_through(&self, timeframe: Timeframe, now_ms: u64) -> (u64, Option<u64>) {
        match self.last_closed_start(timeframe, now_ms) {
            Some(last) => (self.end_of(timeframe, last).unwrap_or(0), Some(last)),
            None => (0, None),
        }
    }

    /// Returns the inclusive start of the newest `limit` `timeframe` bars
    /// before the exclusive `end_ms`, clamped to the calendar's first
    /// session. Returns None for a zero limit or an end before the calendar.
    pub fn lookback_start(&self, timeframe: Timeframe, end_ms: u64, limit: u64) -> Option<u64> {
        let lookback = i64::try_from(limit.checked_sub(1)?).ok()?;
        let last_start = self.floor(timeframe, end_ms.checked_sub(1)?)?;
        self.shift(timeframe, last_start, -lookback).or_else(|| {
            let first = self.local_ms(self.first_day, self.open)?;
            self.ceil(timeframe, first)
        })
    }
}

/// Returns the `n`-th `weekday` of `month` in `year`, or the last for `n` -1.
fn nth_weekday(year: i16, month: i8, weekday: Weekday, n: i8) -> Option<Date> {
    let first = Date::new(year, month, 1).ok()?;
    if n > 0 {
        return first.nth_weekday_of_month(n, weekday).ok();
    }
    first.nth_weekday_of_month(-1, weekday).ok()
}

/// Returns Western Easter Sunday of `year` (anonymous Gregorian algorithm).
fn easter(year: i16) -> Option<Date> {
    let year = i32::from(year);
    let a = year % 19;
    let (b, c) = (year / 100, year % 100);
    let (d, e) = (b / 4, b % 4);
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let (i, k) = (c / 4, c % 4);
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = (h + l - 7 * m + 114) / 31;
    let day = (h + l - 7 * m + 114) % 31 + 1;
    Date::new(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
    )
    .ok()
}

/// Applies the weekend observance rule to the fixed-date holiday `day`;
/// returns None when a Saturday holiday is not moved to Friday.
fn observed(day: Date, saturday_to_friday: bool) -> Option<Date> {
    match day.weekday() {
        Weekday::Saturday if saturday_to_friday => day.yesterday().ok(),
        Weekday::Saturday => None,
        Weekday::Sunday => day.tomorrow().ok(),
        _ => Some(day),
    }
}

/// Returns the fixed-date holiday `month`/`day` of `year`.
fn fixed(year: i16, month: i8, day: i8) -> Option<Date> {
    Date::new(year, month, day).ok()
}

/// Returns the NYSE full-day closures of `year` (weekdays only).
fn nyse_holidays(year: i16) -> BTreeSet<Date> {
    let mut days = vec![
        fixed(year, 1, 1).and_then(|day| observed(day, false)),
        nth_weekday(year, 2, Weekday::Monday, 3),
        easter(year).and_then(|day| day.checked_sub(jiff::Span::new().days(2)).ok()),
        nth_weekday(year, 5, Weekday::Monday, -1),
        fixed(year, 7, 4).and_then(|day| observed(day, true)),
        nth_weekday(year, 9, Weekday::Monday, 1),
        nth_weekday(year, 11, Weekday::Thursday, 4),
        fixed(year, 12, 25).and_then(|day| observed(day, true)),
    ];
    if year >= 1998 {
        days.push(nth_weekday(year, 1, Weekday::Monday, 3));
    }
    if year >= 2022 {
        days.push(fixed(year, 6, 19).and_then(|day| observed(day, true)));
    }
    days.into_iter().flatten().collect()
}

/// NYSE special closures (funerals, September 11, Hurricane Sandy).
const NYSE_SPECIAL_CLOSURES: [(i16, i8, i8); 11] = [
    (1994, 4, 27),
    (2001, 9, 11),
    (2001, 9, 12),
    (2001, 9, 13),
    (2001, 9, 14),
    (2004, 6, 11),
    (2007, 1, 2),
    (2012, 10, 29),
    (2012, 10, 30),
    (2018, 12, 5),
    (2025, 1, 9),
];

/// Returns whether NYSE is closed on weekday `day`.
fn nyse_closed(day: Date) -> bool {
    NYSE_SPECIAL_CLOSURES.contains(&(day.year(), day.month(), day.day()))
        || nyse_holidays(day.year()).contains(&day)
}

/// Returns the rule-based US Treasury market closures of `year`: the NYSE
/// holidays without Good Friday, plus Columbus Day and Veterans Day.
fn bond_holidays(year: i16) -> BTreeSet<Date> {
    let good_friday = easter(year).and_then(|day| day.checked_sub(jiff::Span::new().days(2)).ok());
    let mut days = nyse_holidays(year);
    if let Some(good_friday) = good_friday {
        days.remove(&good_friday);
    }
    days.extend(nth_weekday(year, 10, Weekday::Monday, 2));
    days.extend(fixed(year, 11, 11).and_then(|day| observed(day, false)));
    days
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Converts an RFC 3339 `text` with an explicit offset to epoch milliseconds.
    fn ts(text: &str) -> u64 {
        u64::try_from(text.parse::<Timestamp>().unwrap().as_millisecond()).unwrap()
    }

    /// Converts a New York wall time `text` to epoch milliseconds, using the
    /// UTC offset that the test states independently of the calendar code:
    /// -04:00 in daylight saving time, otherwise -05:00.
    fn ny(text: &str) -> u64 {
        let day: Date = text[..10].parse().unwrap();
        let summer = [
            ("2006-04-02", "2006-10-29"),
            ("2025-03-09", "2025-11-02"),
            ("2026-03-08", "2026-11-01"),
        ]
        .iter()
        .any(|(from, to)| {
            let (from, to): (Date, Date) = (from.parse().unwrap(), to.parse().unwrap());
            from <= day && day <= to
        });
        let hour: u32 = text[11..13].parse().unwrap();
        let edge = |date: &str| day == date.parse::<Date>().unwrap();
        // The switch happens at 02:00 local time on the boundary days.
        let dst = if edge("2026-03-08") || edge("2025-03-09") || edge("2006-04-02") {
            hour >= 2
        } else if edge("2026-11-01") || edge("2025-11-02") || edge("2006-10-29") {
            hour < 2
        } else {
            summer
        };
        ts(&format!(
            "{text}:00{}",
            if dst { "-04:00" } else { "-05:00" }
        ))
    }

    /// Converts a Taipei wall time `text` to epoch milliseconds.
    fn tpe(text: &str) -> u64 {
        ts(&format!("{text}:00+08:00"))
    }

    /// Keeps the session open at 09:30 New York across both DST transitions,
    /// including the pre-2007 rules.
    #[test]
    fn follows_new_york_daylight_saving() {
        for day in [
            "2026-03-06",
            "2026-03-09",
            "2026-10-30",
            "2026-11-02",
            "2006-04-03",
        ] {
            let session = XNYS.session(day.parse().unwrap()).unwrap();
            assert_eq!(session.open_ms, ny(&format!("{day}T09:30")), "{day}");
            assert_eq!(session.close_ms, ny(&format!("{day}T16:00")), "{day}");
        }
        // 2026-03-09 is the first Monday on EDT: 13:30 UTC, not 14:30.
        assert_eq!(
            XNYS.session("2026-03-09".parse().unwrap()).unwrap().open_ms,
            ts("2026-03-09T13:30:00Z")
        );
        // In 2006 the switch came on the first Sunday of April.
        assert_eq!(
            XNYS.session("2006-03-31".parse().unwrap()).unwrap().open_ms,
            ts("2006-03-31T14:30:00Z")
        );
    }

    /// Closes NYSE on rule holidays, observed days and special closures.
    #[test]
    fn closes_on_nyse_holidays() {
        for day in [
            "2026-01-01",
            "2026-01-19",
            "2026-02-16",
            "2026-04-03",
            "2026-05-25",
            "2026-06-19",
            "2026-07-03",
            "2026-09-07",
            "2026-11-26",
            "2026-12-25",
            "2025-01-09",
            "2012-10-29",
            "2021-12-24",
            "2027-06-18",
        ] {
            assert!(XNYS.session(day.parse().unwrap()).is_none(), "{day}");
        }
        // New Year's Day 2022 fell on a Saturday and was not observed on Friday.
        assert!(XNYS.session("2021-12-31".parse().unwrap()).is_some());
        // Juneteenth only from 2022; MLK day only from 1998.
        assert!(XNYS.session("2021-06-18".parse().unwrap()).is_some());
        assert!(XNYS.session("1997-01-20".parse().unwrap()).is_some());
    }

    /// Shortens the session after Thanksgiving and on July 3 and Christmas Eve.
    #[test]
    fn closes_early_at_one_pm() {
        for day in [
            "2025-11-28",
            "2025-07-03",
            "2025-12-24",
            "2026-11-27",
            "2026-12-24",
        ] {
            let session = XNYS.session(day.parse().unwrap()).unwrap();
            assert_eq!(session.close_ms, ny(&format!("{day}T13:00")), "{day}");
        }
        // July 3, 2026 is the observed Independence Day holiday (a Friday).
        assert!(XNYS.session("2026-07-03".parse().unwrap()).is_none());
        let early = XNYS.session("2025-11-28".parse().unwrap()).unwrap();
        assert_eq!(
            XNYS.floor(Timeframe::Hour, early.close_ms - 1),
            Some(ny("2025-11-28T12:30"))
        );
        assert_eq!(
            XNYS.end_of(Timeframe::Hour, ny("2025-11-28T12:30")),
            Some(early.close_ms)
        );
    }

    /// Cuts hourly bars at the close and moves across sessions and weekends.
    #[test]
    fn aligns_intraday_bars_to_sessions() {
        let open = ny("2026-11-20T09:30");
        let close = ny("2026-11-20T16:00");
        assert_eq!(
            XNYS.floor(Timeframe::Hour, ny("2026-11-20T10:45")),
            Some(ny("2026-11-20T10:30"))
        );
        assert_eq!(
            XNYS.end_of(Timeframe::Hour, ny("2026-11-20T15:30")),
            Some(close)
        );
        assert_eq!(
            XNYS.floor(Timeframe::Hour, ny("2026-11-21T12:00")),
            Some(ny("2026-11-20T15:30"))
        );
        assert_eq!(
            XNYS.ceil(Timeframe::Hour, ny("2026-11-20T16:10")),
            Some(ny("2026-11-23T09:30"))
        );
        assert_eq!(
            XNYS.shift(Timeframe::Hour, open, -1),
            Some(ny("2026-11-19T15:30"))
        );
        assert_eq!(
            XNYS.shift(Timeframe::Hour, ny("2026-11-20T15:30"), 1),
            Some(ny("2026-11-23T09:30"))
        );
        assert_eq!(XNYS.bars_between(Timeframe::Hour, open, close), 7);
        assert_eq!(
            XNYS.bars_between(Timeframe::Minute, open, ny("2026-11-23T09:32")),
            392
        );
        assert_eq!(XNYS.bars_between(Timeframe::FourHours, open, close), 2);
        assert!(XNYS.is_aligned(Timeframe::Minute, ny("2026-11-20T15:59")));
        assert!(!XNYS.is_aligned(Timeframe::Minute, close));
        assert!(XNYS.is_open(ny("2026-11-20T15:59")) && !XNYS.is_open(close));
        assert_eq!(
            XNYS.last_closed_start(Timeframe::Hour, ny("2026-11-20T11:00")),
            Some(open)
        );
        assert_eq!(
            XNYS.closed_through(Timeframe::Day, ny("2026-11-21T00:00")),
            (close, Some(open))
        );
    }

    /// Spans ISO weeks and calendar months across holidays.
    #[test]
    fn groups_weeks_and_months() {
        // Thanksgiving week 2026: Monday to Friday's early close.
        let week = XNYS.floor(Timeframe::Week, ny("2026-11-25T12:00")).unwrap();
        assert_eq!(week, ny("2026-11-23T09:30"));
        assert_eq!(
            XNYS.end_of(Timeframe::Week, week),
            Some(ny("2026-11-27T13:00"))
        );
        // January 2026 starts on Friday the 2nd after New Year's Day.
        let month = XNYS
            .floor(Timeframe::Month, ny("2026-01-20T10:00"))
            .unwrap();
        assert_eq!(month, ny("2026-01-02T09:30"));
        assert_eq!(
            XNYS.shift(Timeframe::Month, month, 1),
            Some(ny("2026-02-02T09:30"))
        );
        assert!(XNYS.contains(Timeframe::Month, Timeframe::Day));
        assert!(!XNYS.contains(Timeframe::Month, Timeframe::Week));
        assert!(XNYS.contains(Timeframe::FourHours, Timeframe::Hour));
        assert!(!XNYS.contains(Timeframe::Hour, Timeframe::Hour));
    }

    /// Follows the TWSE table: Lunar New Year, typhoon days and makeup Saturdays.
    #[test]
    fn follows_the_twse_table() {
        let session = XTAI.session("2026-11-25".parse().unwrap()).unwrap();
        assert_eq!(session.open_ms, tpe("2026-11-25T09:00"));
        assert_eq!(session.close_ms, tpe("2026-11-25T13:30"));
        assert_eq!(XTAI.close_grace_ms(), 60_000);
        // 2026 Lunar New Year closures and the National Day holiday.
        for day in ["2026-02-16", "2026-02-17", "2026-10-09"] {
            assert!(XTAI.session(day.parse().unwrap()).is_none(), "{day}");
        }
        // A Saturday makeup session listed in the table trades.
        assert!(XTAI.session("2006-10-14".parse().unwrap()).is_some());
        assert!(XTAI.session("2026-11-28".parse().unwrap()).is_none());
        // The fixture days of the 0050 split are sessions.
        assert!(XTAI.is_aligned(Timeframe::Day, 1_749_517_200_000));
        assert!(XTAI.is_aligned(Timeframe::Day, 1_750_208_400_000));
        assert!(XTAI.is_aligned(Timeframe::Day, 1_795_568_400_000));
        assert_eq!(
            XTAI.bars_between(
                Timeframe::Hour,
                tpe("2026-11-25T09:00"),
                tpe("2026-11-26T00:00")
            ),
            5
        );
    }

    /// Lets runtime closures remove a session that the table still lists.
    #[test]
    fn applies_announced_closures() {
        let day: Date = "2027-12-30".parse().unwrap();
        let calendar = ExchangeCalendar {
            id: CalendarId::Xtai,
            zone: Zone::Taipei,
            open: Time::constant(9, 0, 0, 0),
            close: Time::constant(13, 30, 0, 0),
            rule: Rule::Table,
            table: None,
            first_day: Date::constant(2005, 1, 1),
            close_grace_ms: 0,
            extra_closures: RwLock::default(),
        };
        assert!(calendar.session(day).is_some());
        calendar.add_closures([day]);
        assert!(calendar.session(day).is_none());
    }

    /// Publishes on Good Friday but closes on Columbus and Veterans Days.
    #[test]
    fn follows_the_bond_calendar() {
        assert!(USBOND.session("2026-04-03".parse().unwrap()).is_some());
        assert!(USBOND.session("2026-10-12".parse().unwrap()).is_none());
        assert!(USBOND.session("2026-11-11".parse().unwrap()).is_none());
        // Beyond the observed table the rule applies, with Good Friday open.
        assert!(USBOND.session("2027-03-26".parse().unwrap()).is_some());
        assert!(USBOND.session("2027-10-11".parse().unwrap()).is_none());
        let session = USBOND.session("2026-11-20".parse().unwrap()).unwrap();
        assert_eq!(session.open_ms, ny("2026-11-20T08:00"));
    }

    /// Clamps a lookback to the first session and finds local midnight.
    #[test]
    fn bounds_lookbacks_and_finds_exchange_dates() {
        let first = XNYS.session("1990-01-02".parse().unwrap()).unwrap();
        assert_eq!(
            XNYS.lookback_start(Timeframe::Day, first.close_ms, 10),
            Some(first.open_ms)
        );
        let end = ny("2026-11-21T00:00");
        assert_eq!(
            XNYS.lookback_start(Timeframe::Day, end, 2),
            Some(ny("2026-11-19T09:30"))
        );
        assert_eq!(
            XTAI.local_midnight(tpe("2026-11-25T08:00")),
            Some(tpe("2026-11-25T00:00"))
        );
        assert_eq!(
            XNYS.local_midnight(ny("2026-03-08T23:59")),
            Some(ny("2026-03-08T00:00"))
        );
    }

    /// Keeps the embedded tables identical to the Python service's copies.
    #[test]
    fn embedded_tables_match_the_python_service() {
        let python = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../joseph-market-engine/src/joseph/domain/calendar_data/"
        );
        for (name, embedded) in [
            ("xtai.json", include_str!("../calendar_data/xtai.json")),
            ("usbond.json", include_str!("../calendar_data/usbond.json")),
        ] {
            if let Ok(original) = std::fs::read_to_string(format!("{python}{name}")) {
                assert_eq!(original, embedded, "{name} drifted from the Python table");
            }
        }
    }
}
