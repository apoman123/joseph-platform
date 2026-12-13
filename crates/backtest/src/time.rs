// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! UTC calendar arithmetic for monthly returns and CSV dates, without a
//! time-zone dependency (the crate also builds for Wasm script guests).

/// Milliseconds in a day.
const DAY_MS: i64 = 86_400_000;

/// Returns the UTC civil date (year, month 1–12, day 1–31) of `days` since
/// 1970-01-01, by Howard Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

/// Returns a number that is the same for every time in one UTC month and
/// grows by one each month.
pub(crate) fn month_index(time_ms: i64) -> i64 {
    let (year, month, _) = civil_from_days(time_ms.div_euclid(DAY_MS));
    year * 12 + i64::from(month)
}

/// Returns the hour of `time_ms` in UTC, 0–23.
pub(crate) fn hour_of_day(time_ms: i64) -> i64 {
    time_ms.rem_euclid(DAY_MS) / 3_600_000
}

/// Returns the UTC year of `time_ms`.
pub(crate) fn year_of(time_ms: i64) -> i64 {
    civil_from_days(time_ms.div_euclid(DAY_MS)).0
}

/// Returns the day of week of `time_ms` in UTC, 0–6 with Sunday first (the
/// epoch day 1970-01-01 was a Thursday).
pub(crate) fn day_of_week(time_ms: i64) -> i64 {
    (time_ms.div_euclid(DAY_MS) + 4).rem_euclid(7)
}

/// Returns the month of `time_ms` in UTC, 1–12.
pub(crate) fn month_of_year(time_ms: i64) -> i64 {
    let (_, month, _) = civil_from_days(time_ms.div_euclid(DAY_MS));
    i64::from(month)
}

/// Returns `time_ms` as `YYYY-MM-DD HH:MM` in UTC, the List of trades'
/// default date format.
pub fn utc_minutes(time_ms: i64) -> String {
    let (year, month, day) = civil_from_days(time_ms.div_euclid(DAY_MS));
    let minutes = time_ms.rem_euclid(DAY_MS) / 60_000;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        minutes / 60,
        minutes % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks dates around the epoch, a leap day and a pre-epoch time.
    #[test]
    fn civil_dates() {
        assert_eq!(utc_minutes(0), "1970-01-01 00:00");
        assert_eq!(
            utc_minutes(951_782_400_000 + 90 * 60_000),
            "2000-02-29 01:30"
        );
        assert_eq!(utc_minutes(1_795_939_200_000), "2026-11-29 08:00");
        assert_eq!(utc_minutes(-60_000), "1969-12-31 23:59");
        assert_eq!(month_index(0), 1970 * 12 + 1);
        assert_eq!(month_index(951_782_400_000), 2000 * 12 + 2);
        assert_eq!(month_index(951_868_800_000), 2000 * 12 + 3);
    }

    /// Checks the hour, day-of-week and month-of-year decomposition.
    #[test]
    fn time_of_day_parts() {
        // 1970-01-01 00:00 UTC was a Thursday, in month 1.
        assert_eq!(hour_of_day(0), 0);
        assert_eq!(day_of_week(0), 4);
        assert_eq!(month_of_year(0), 1);
        // 2026-11-29 08:00 UTC, a Sunday, in month 11.
        let t = 1_795_939_200_000;
        assert_eq!(hour_of_day(t), 8);
        assert_eq!(day_of_week(t), 0);
        assert_eq!(month_of_year(t), 11);
        assert_eq!(year_of(0), 1970);
        assert_eq!(year_of(t), 2026);
        assert_eq!(year_of(-60_000), 1969);
    }
}
