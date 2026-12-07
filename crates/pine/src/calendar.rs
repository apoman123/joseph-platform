// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! When bars really open and close, from the host's exchange calendar.
//!
//! Ported from OpenTern `crates/core/src/bartime.rs` and the parts of
//! `crates/core/src/calendar.rs` the engine asks about (`session_times`,
//! `last_close_in`, `closes_at`, `us_extended`) at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes: OpenTern's
//! `Market` enum and its holiday tables are replaced by the
//! [`SessionCalendar`] trait the host implements; with the `market-core`
//! feature, [`ExchangeCalendarAdapter`] implements it over
//! `joseph-market-core`'s exchange calendars, so Pine and the Market service
//! share one calendar of record. The thread-local memo caches became a
//! per-calendar cache inside the adapter.
//!
//! Daily and longer bars may be stamped either at 00:00 UTC of their local
//! date (OpenTern's convention) or at their session open (Joseph's): a bar
//! not stamped at midnight UTC is taken to open at its stamp.

use crate::bar::{Timeframe, Unit};
use jiff::civil::Date;
use std::fmt::Debug;

/// One day in milliseconds.
pub const DAY: i64 = 86_400_000;

/// The extended-hours phase of an exchange that has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtendedPhase {
    /// Before the regular open.
    Pre,
    /// After the regular close.
    Post,
}

/// An exchange's trading sessions, as the host knows them.
///
/// Markets that trade around the clock (crypto) have no calendar: the host
/// passes `None` and every day runs midnight to midnight UTC.
pub trait SessionCalendar: Send + Sync + Debug + std::panic::RefUnwindSafe {
    /// Returns the regular session `(open_ms, close_ms)` of the
    /// exchange-local date `day`, or `None` when the exchange is closed.
    fn session(&self, day: Date) -> Option<(i64, i64)>;

    /// Returns the exchange-local date at `ts_ms`.
    fn local_date(&self, ts_ms: i64) -> Option<Date>;

    /// Returns the extended-hours phase at `ts_ms`, for exchanges with pre-
    /// and post-market trading; `None` otherwise.
    fn extended_phase(&self, ts_ms: i64) -> Option<ExtendedPhase> {
        let _ = ts_ms;
        None
    }
}

/// Returns the civil date `day` days after 1970-01-01.
pub fn date_of(day: i64) -> Date {
    jiff::civil::date(1970, 1, 1)
        .checked_add(jiff::Span::new().days(day.clamp(-700_000, 2_900_000)))
        .unwrap_or(jiff::civil::date(1970, 1, 1))
}

/// Returns the number of days from 1970-01-01 to `d`.
pub fn days_to(d: Date) -> i64 {
    jiff::civil::date(1970, 1, 1)
        .until(d)
        .map_or(0, |s| i64::from(s.get_days()))
}

/// Returns local midnight of day number `day` in `tz`, as UTC ms.
pub fn midnight(day: i64, tz: &jiff::tz::TimeZone) -> i64 {
    date_of(day)
        .to_zoned(tz.clone())
        .map_or(day * DAY, |z| z.timestamp().as_millisecond())
}

/// Returns the local date of the `tf` bar stamped `t` in `tz`, as days since
/// 1970.
pub fn day_of(tf: Timeframe, t: i64, tz: &jiff::tz::TimeZone) -> i64 {
    if !tf.is_intraday() && t.rem_euclid(DAY) == 0 {
        return t.div_euclid(DAY);
    }
    local_day(t, tz)
}

/// Returns the local date of `t` in `tz`, as days since 1970.
pub fn local_day(t: i64, tz: &jiff::tz::TimeZone) -> i64 {
    match jiff::Timestamp::from_millisecond(t) {
        Ok(ts) => days_to(ts.to_zoned(tz.clone()).date()),
        Err(_) => t.div_euclid(DAY),
    }
}

/// Returns the exchange-local day of `t` under `cal`, or the UTC day.
pub fn local_day_in(cal: Option<&dyn SessionCalendar>, t: i64) -> i64 {
    match cal.and_then(|c| c.local_date(t)) {
        Some(d) => days_to(d),
        None => t.div_euclid(DAY),
    }
}

/// Returns the session of local day number `day`, if the exchange has set
/// hours and trades that day.
pub fn session_on(cal: Option<&dyn SessionCalendar>, day: i64) -> Option<(i64, i64)> {
    cal?.session(date_of(day))
}

/// Returns the local days `[first, last)` a daily-or-longer bar stamped `t`
/// covers.
fn days_in(tf: Timeframe, t: i64, tz: &jiff::tz::TimeZone) -> (i64, i64) {
    let first = day_of(tf, t, tz);
    let n = i64::from(tf.count.max(1));
    let last = match tf.unit {
        Unit::Week => first + 7 * n,
        Unit::Month => days_to(
            date_of(first)
                .checked_add(jiff::Span::new().months(n))
                .unwrap_or(date_of(first)),
        ),
        _ => first + n,
    };
    (first, last)
}

/// Returns when the `tf` bar stamped `t` opens. A daily-or-longer bar
/// stamped at midnight UTC opens with its first session.
pub fn open_in(
    tf: Timeframe,
    t: i64,
    tz: &jiff::tz::TimeZone,
    cal: Option<&dyn SessionCalendar>,
) -> i64 {
    if tf.is_intraday() || t.rem_euclid(DAY) != 0 {
        return t;
    }
    let (first, last) = days_in(tf, t, tz);
    for d in first..last.min(first + 12) {
        if let Some((open, _)) = session_on(cal, d) {
            return open;
        }
    }
    midnight(first, tz)
}

/// Returns when the `tf` bar stamped `t` closes: no later than the session
/// it is in, and for daily and longer bars with their last session (a
/// stock's daily bar ends at the close, not at midnight).
pub fn close_in(
    tf: Timeframe,
    t: i64,
    tz: &jiff::tz::TimeZone,
    cal: Option<&dyn SessionCalendar>,
) -> i64 {
    if let Some(ms) = tf.millis().filter(|_| tf.is_intraday()) {
        let end = t + ms;
        return match session_on(cal, local_day_in(cal, t)) {
            Some((_, close)) if close > t && close < end => close,
            _ => end,
        };
    }
    let (first, last) = days_in(tf, t, tz);
    let (start, end) = (midnight(first, tz), midnight(last, tz));
    last_close_in(cal, first, last, start, end).unwrap_or(end)
}

/// Returns the last session close in local days `[first, last)` that falls
/// in `(start, end]`.
fn last_close_in(
    cal: Option<&dyn SessionCalendar>,
    first: i64,
    last: i64,
    start: i64,
    end: i64,
) -> Option<i64> {
    let cal = cal?;
    let mut d = last - 1;
    for _ in 0..400 {
        if d < first {
            return None;
        }
        if let Some((_, close)) = cal.session(date_of(d))
            && close > start
            && close <= end
        {
            return Some(close);
        }
        d -= 1;
    }
    None
}

/// Returns whether `t` is the moment the exchange's session ends that day.
pub fn closes_at(cal: Option<&dyn SessionCalendar>, t: i64) -> bool {
    session_on(cal, local_day_in(cal, t)).is_some_and(|(_, close)| close == t)
}

#[cfg(feature = "market-core")]
pub use adapter::ExchangeCalendarAdapter;

/// The `joseph-market-core` calendar adapter.
#[cfg(feature = "market-core")]
mod adapter {
    use super::{ExtendedPhase, SessionCalendar};
    use jiff::civil::Date;
    use joseph_market_core::calendar::{CalendarId, ExchangeCalendar};

    /// US pre-market starts this long before a 09:30 open (04:00 New York).
    const US_PRE_MS: i64 = 5 * 3_600_000 + 30 * 60_000;
    /// US after-hours trading lasts this long after the close.
    const US_POST_MS: i64 = 4 * 3_600_000;

    /// A [`SessionCalendar`] over one of `joseph-market-core`'s exchange
    /// calendars (XNYS, XTAI, XNSE, USBOND).
    #[derive(Clone, Copy, Debug)]
    pub struct ExchangeCalendarAdapter {
        /// The calendar of record.
        calendar: &'static ExchangeCalendar,
        /// The symbol trades before and after the regular session (US
        /// stocks and funds).
        extended_hours: bool,
    }

    impl ExchangeCalendarAdapter {
        /// Returns an adapter over `calendar`; `extended_hours` enables the
        /// US pre- and post-market phases.
        pub fn new(calendar: &'static ExchangeCalendar, extended_hours: bool) -> Self {
            Self {
                calendar,
                extended_hours: extended_hours && calendar.id() == CalendarId::Xnys,
            }
        }
    }

    impl SessionCalendar for ExchangeCalendarAdapter {
        fn session(&self, day: Date) -> Option<(i64, i64)> {
            let s = self.calendar.session(day)?;
            Some((
                i64::try_from(s.open_ms).ok()?,
                i64::try_from(s.close_ms).ok()?,
            ))
        }

        fn local_date(&self, ts_ms: i64) -> Option<Date> {
            self.calendar.local_day(u64::try_from(ts_ms).ok()?)
        }

        fn extended_phase(&self, ts_ms: i64) -> Option<ExtendedPhase> {
            if !self.extended_hours {
                return None;
            }
            let (open, close) = self.session(self.local_date(ts_ms)?)?;
            if ts_ms >= open - US_PRE_MS && ts_ms < open {
                Some(ExtendedPhase::Pre)
            } else if ts_ms >= close && ts_ms < close + US_POST_MS {
                Some(ExtendedPhase::Post)
            } else {
                None
            }
        }
    }

    /// Tests the session calendar.
    #[cfg(test)]
    mod tests {
        use super::*;
        use joseph_market_core::calendar::XNYS;

        /// Checks NYSE regular hours and the US extended phases.
        #[test]
        fn nyse_sessions_and_extended_hours() {
            let cal = ExchangeCalendarAdapter::new(&XNYS, true);
            let day = jiff::civil::date(2024, 7, 2);
            let (open, close) = cal.session(day).expect("a Tuesday trades");
            assert_eq!(close - open, 390 * 60_000);
            assert_eq!(cal.local_date(open), Some(day));
            assert_eq!(cal.extended_phase(open - 60_000), Some(ExtendedPhase::Pre));
            assert_eq!(cal.extended_phase(close), Some(ExtendedPhase::Post));
            assert_eq!(cal.extended_phase(open), None);
            assert_eq!(cal.session(jiff::civil::date(2024, 7, 4)), None);
        }
    }
}
