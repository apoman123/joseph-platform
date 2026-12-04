// SPDX-License-Identifier: AGPL-3.0-only
//! Wall-time helpers: epoch milliseconds of New York and Taipei wall times.
//!
//! New York uses the United States DST rule in force since 2007 (second
//! Sunday of March to first Sunday of November, both at 02:00 local); the
//! tests pin times well away from the transition hours. Taipei has no DST.

use std::time::{SystemTime, UNIX_EPOCH};

use jiff::civil::{self, Weekday};
use jiff::tz::{self, TimeZone};

/// One minute in milliseconds.
pub const MINUTE_MS: i64 = 60_000;
/// One hour in milliseconds.
pub const HOUR_MS: i64 = 3_600_000;
/// One day in milliseconds.
pub const DAY_MS: i64 = 86_400_000;

/// Returns the current wall clock in UTC epoch milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Returns the civil date-time of `year`-`month`-`day` `hour`:`minute`.
///
/// # Panics
///
/// Panics on an invalid date or time (a bug in the calling test).
fn civil_time(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> civil::DateTime {
    civil::DateTime::new(year, month, day, hour, minute, 0, 0).unwrap_or_else(|err| {
        panic!("invalid wall time {year}-{month}-{day} {hour}:{minute}: {err}")
    })
}

/// Returns the UTC offset in hours of New York at the local time `local`.
fn new_york_offset(local: civil::DateTime) -> i8 {
    let year = local.year();
    let transition = |month: i8, nth: i8| {
        civil::date(year, month, 1)
            .nth_weekday_of_month(nth, Weekday::Sunday)
            .map(|day| day.at(2, 0, 0, 0))
    };
    match (transition(3, 2), transition(11, 1)) {
        (Ok(start), Ok(end)) if start <= local && local < end => -4,
        _ => -5,
    }
}

/// Returns the UTC epoch milliseconds of `local` at the fixed `offset_hours`.
fn at_offset(local: civil::DateTime, offset_hours: i8) -> i64 {
    local
        .to_zoned(TimeZone::fixed(tz::offset(offset_hours)))
        .map_or(0, |zoned| zoned.timestamp().as_millisecond())
}

/// Returns the UTC epoch milliseconds of a New York wall time
/// (`year`-`month`-`day` `hour`:`minute`).
///
/// # Panics
///
/// Panics on an invalid date or time.
pub fn ny_ms(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> i64 {
    let local = civil_time(year, month, day, hour, minute);
    at_offset(local, new_york_offset(local))
}

/// Returns the UTC epoch milliseconds of New York midnight on
/// `year`-`month`-`day`.
///
/// # Panics
///
/// Panics on an invalid date.
pub fn ny_day_ms(year: i16, month: i8, day: i8) -> i64 {
    ny_ms(year, month, day, 0, 0)
}

/// Returns the UTC epoch milliseconds of a Taipei wall time
/// (`year`-`month`-`day` `hour`:`minute`).
///
/// # Panics
///
/// Panics on an invalid date or time.
pub fn taipei_ms(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> i64 {
    at_offset(civil_time(year, month, day, hour, minute), 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks New York standard and daylight offsets against known instants.
    #[test]
    fn new_york_follows_us_dst() {
        // Wed 18 Nov 2026 10:00 ET is 15:00 UTC (EST).
        assert_eq!(ny_ms(2026, 11, 18, 10, 0), 1_795_014_000_000);
        // Fri 3 Apr 2026 08:00 ET is 12:00 UTC (EDT).
        assert_eq!(ny_ms(2026, 4, 3, 8, 0), 1_775_217_600_000);
        // DST 2026 runs from 8 March to 1 November.
        assert_eq!(ny_ms(2026, 3, 8, 3, 0) - ny_ms(2026, 3, 8, 1, 0), HOUR_MS);
        assert_eq!(
            ny_ms(2026, 11, 1, 3, 0) - ny_ms(2026, 11, 1, 1, 0),
            3 * HOUR_MS
        );
        assert_eq!(ny_day_ms(2026, 1, 1), 1_767_243_600_000);
    }

    /// Checks Taipei's fixed +08:00 offset.
    #[test]
    fn taipei_is_utc_plus_eight() {
        // 11 Feb 2027 09:00 Taipei is 01:00 UTC.
        assert_eq!(taipei_ms(2027, 2, 11, 9, 0), 1_802_307_600_000);
    }
}
