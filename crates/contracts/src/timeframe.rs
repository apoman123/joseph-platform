// SPDX-License-Identifier: MIT
//! UTC candle grid shared by the venue-native intervals.

use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display};

const DAY_MS: i64 = 86_400_000;
const MONDAY_MS: i64 = 4 * DAY_MS;

/// UTC-aligned candle intervals of the v1 contract served by the Rust slice.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum Timeframe {
    /// A one-second bar, built from public trades.
    #[serde(rename = "1s")]
    Second,
    /// A five-second bar, built from public trades.
    #[serde(rename = "5s")]
    FiveSeconds,
    /// A fifteen-second bar, built from public trades.
    #[serde(rename = "15s")]
    FifteenSeconds,
    /// A thirty-second bar, built from public trades.
    #[serde(rename = "30s")]
    ThirtySeconds,
    /// A one-minute bar.
    #[serde(rename = "1m")]
    Minute,
    /// A three-minute bar.
    #[serde(rename = "3m")]
    ThreeMinutes,
    /// A five-minute bar.
    #[serde(rename = "5m")]
    FiveMinutes,
    /// A ten-minute bar.
    #[serde(rename = "10m")]
    TenMinutes,
    /// A fifteen-minute bar.
    #[serde(rename = "15m")]
    FifteenMinutes,
    /// A thirty-minute bar.
    #[serde(rename = "30m")]
    ThirtyMinutes,
    /// A forty-five-minute bar.
    #[serde(rename = "45m")]
    FortyFiveMinutes,
    /// A one-hour bar.
    #[serde(rename = "1h")]
    Hour,
    /// A two-hour bar.
    #[serde(rename = "2h")]
    TwoHours,
    /// A four-hour bar.
    #[serde(rename = "4h")]
    FourHours,
    /// A six-hour bar.
    #[serde(rename = "6h")]
    SixHours,
    /// An eight-hour bar.
    #[serde(rename = "8h")]
    EightHours,
    /// A twelve-hour bar.
    #[serde(rename = "12h")]
    TwelveHours,
    /// A bar from 00:00 UTC to the next midnight.
    #[serde(rename = "1d")]
    Day,
    /// A week starting at 00:00 UTC on Monday.
    #[serde(rename = "1w")]
    Week,
    /// A UTC calendar month starting on the first day.
    #[serde(rename = "1M")]
    Month,
}

impl Timeframe {
    /// Every contract interval, shortest first.
    pub const ALL: [Self; 20] = [
        Self::Second,
        Self::FiveSeconds,
        Self::FifteenSeconds,
        Self::ThirtySeconds,
        Self::Minute,
        Self::ThreeMinutes,
        Self::FiveMinutes,
        Self::TenMinutes,
        Self::FifteenMinutes,
        Self::ThirtyMinutes,
        Self::FortyFiveMinutes,
        Self::Hour,
        Self::TwoHours,
        Self::FourHours,
        Self::SixHours,
        Self::EightHours,
        Self::TwelveHours,
        Self::Day,
        Self::Week,
        Self::Month,
    ];

    /// The seconds intervals, which the engine builds from public trades.
    pub const SECONDS: [Self; 4] = [
        Self::Second,
        Self::FiveSeconds,
        Self::FifteenSeconds,
        Self::ThirtySeconds,
    ];

    /// Every interval of one minute and longer, shortest first.
    pub const MINUTE_AND_ABOVE: [Self; 16] = [
        Self::Minute,
        Self::ThreeMinutes,
        Self::FiveMinutes,
        Self::TenMinutes,
        Self::FifteenMinutes,
        Self::ThirtyMinutes,
        Self::FortyFiveMinutes,
        Self::Hour,
        Self::TwoHours,
        Self::FourHours,
        Self::SixHours,
        Self::EightHours,
        Self::TwelveHours,
        Self::Day,
        Self::Week,
        Self::Month,
    ];

    /// The intervals of one minute and longer that venues commonly publish
    /// as klines, shortest first: [`Self::MINUTE_AND_ABOVE`] without `10m`
    /// and `45m`.
    pub const KLINES: [Self; 14] = [
        Self::Minute,
        Self::ThreeMinutes,
        Self::FiveMinutes,
        Self::FifteenMinutes,
        Self::ThirtyMinutes,
        Self::Hour,
        Self::TwoHours,
        Self::FourHours,
        Self::SixHours,
        Self::EightHours,
        Self::TwelveHours,
        Self::Day,
        Self::Week,
        Self::Month,
    ];

    /// Returns whether this is a seconds interval built from public trades.
    pub const fn is_seconds(self) -> bool {
        matches!(
            self,
            Self::Second | Self::FiveSeconds | Self::FifteenSeconds | Self::ThirtySeconds
        )
    }

    /// Returns the duration in milliseconds of a fixed interval, or None
    /// for a calendar month.
    pub const fn duration_ms(self) -> Option<u64> {
        match self.fixed_ms() {
            Some(ms) => Some(ms.unsigned_abs()),
            None => None,
        }
    }

    /// Returns the duration in milliseconds for a fixed interval.
    /// Month boundaries depend on the calendar and return None.
    const fn fixed_ms(self) -> Option<i64> {
        Some(match self {
            Self::Second => 1_000,
            Self::FiveSeconds => 5_000,
            Self::FifteenSeconds => 15_000,
            Self::ThirtySeconds => 30_000,
            Self::Minute => 60_000,
            Self::ThreeMinutes => 180_000,
            Self::FiveMinutes => 300_000,
            Self::TenMinutes => 600_000,
            Self::FifteenMinutes => 900_000,
            Self::ThirtyMinutes => 1_800_000,
            Self::FortyFiveMinutes => 2_700_000,
            Self::Hour => 3_600_000,
            Self::TwoHours => 7_200_000,
            Self::FourHours => 14_400_000,
            Self::SixHours => 21_600_000,
            Self::EightHours => 28_800_000,
            Self::TwelveHours => 43_200_000,
            Self::Day => DAY_MS,
            Self::Week => 7 * DAY_MS,
            Self::Month => return None,
        })
    }

    /// Returns the UTC epoch offset used by fixed interval boundaries.
    const fn offset_ms(self) -> i64 {
        if matches!(self, Self::Week) {
            MONDAY_MS
        } else {
            0
        }
    }

    /// Returns the signed bucket index for UTC epoch `timestamp_ms`, or None
    /// when it falls beyond the representable fixed or civil date range.
    fn bucket(self, timestamp_ms: u64) -> Option<i64> {
        let time = i64::try_from(timestamp_ms).ok()?;
        if let Some(step) = self.fixed_ms() {
            return Some((time - self.offset_ms()).div_euclid(step));
        }
        let date = Timestamp::from_millisecond(time)
            .ok()?
            .to_zoned(TimeZone::UTC)
            .date();
        Some(i64::from(date.year()) * 12 + i64::from(date.month()) - 1)
    }

    /// Returns the UTC epoch millisecond boundary of a signed `bucket`.
    /// Returns None for negative, overflowing or unrepresentable dates.
    fn boundary(self, bucket: i64) -> Option<u64> {
        let start = if let Some(step) = self.fixed_ms() {
            bucket.checked_mul(step)?.checked_add(self.offset_ms())?
        } else {
            let year = i16::try_from(bucket.div_euclid(12)).ok()?;
            let month = i8::try_from(bucket.rem_euclid(12) + 1).ok()?;
            Date::new(year, month, 1)
                .ok()?
                .at(0, 0, 0, 0)
                .to_zoned(TimeZone::UTC)
                .ok()?
                .timestamp()
                .as_millisecond()
        };
        u64::try_from(start).ok()
    }

    /// Returns the candle opening at or before `timestamp_ms` in UTC epoch
    /// milliseconds, or None for an unrepresentable opening.
    pub fn floor(self, timestamp_ms: u64) -> Option<u64> {
        self.boundary(self.bucket(timestamp_ms)?)
    }

    /// Returns the first opening at or after `timestamp_ms`, including the
    /// first representable Monday for a timestamp in the Unix epoch week.
    pub fn ceil(self, timestamp_ms: u64) -> Option<u64> {
        let bucket = self.bucket(timestamp_ms)?;
        if self.boundary(bucket) == Some(timestamp_ms) {
            Some(timestamp_ms)
        } else {
            self.boundary(bucket.checked_add(1)?)
        }
    }

    /// Moves from aligned UTC epoch `start_ms` by the given signed bar count.
    /// Returns None for a misaligned input or unrepresentable boundary.
    pub fn shift(self, start_ms: u64, bars: i64) -> Option<u64> {
        let bucket = self.bucket(start_ms)?;
        if self.boundary(bucket) != Some(start_ms) {
            return None;
        }
        self.boundary(bucket.checked_add(bars)?)
    }

    /// Returns the exclusive end of the bar opening at `start_ms` in UTC.
    /// Returns None for misaligned inputs or unrepresentable dates.
    pub fn end_of(self, start_ms: u64) -> Option<u64> {
        self.shift(start_ms, 1)
    }

    /// Finds the earliest opening amongst the newest `limit` slots before
    /// exclusive UTC `end_ms`. Clips the window at the first representable
    /// epoch opening. Returns None for a zero limit or invalid end.
    pub fn newest_window(self, end_ms: u64, limit: u64) -> Option<u64> {
        let earliest = self.bucket(self.ceil(0)?)?;
        let newest = self.bucket(end_ms.checked_sub(1)?)?;
        let lookback = i64::try_from(limit.checked_sub(1)?).ok()?;
        self.boundary(newest.saturating_sub(lookback).max(earliest))
    }

    /// Counts openings from aligned UTC `start_ms` to exclusive `end_ms`.
    /// Returns None for a misaligned start or an unrepresentable range.
    pub fn count(self, start_ms: u64, end_ms: u64) -> Option<u64> {
        let start = self.bucket(start_ms)?;
        if self.boundary(start) != Some(start_ms) {
            return None;
        }
        if end_ms <= start_ms {
            return Some(0);
        }
        let last = self.bucket(end_ms - 1)?;
        u64::try_from(last.checked_sub(start)?.checked_add(1)?).ok()
    }
}

impl Display for Timeframe {
    /// Writes the case-sensitive v1 timeframe token to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Second => "1s",
            Self::FiveSeconds => "5s",
            Self::FifteenSeconds => "15s",
            Self::ThirtySeconds => "30s",
            Self::Minute => "1m",
            Self::ThreeMinutes => "3m",
            Self::FiveMinutes => "5m",
            Self::TenMinutes => "10m",
            Self::FifteenMinutes => "15m",
            Self::ThirtyMinutes => "30m",
            Self::FortyFiveMinutes => "45m",
            Self::Hour => "1h",
            Self::TwoHours => "2h",
            Self::FourHours => "4h",
            Self::SixHours => "6h",
            Self::EightHours => "8h",
            Self::TwelveHours => "12h",
            Self::Day => "1d",
            Self::Week => "1w",
            Self::Month => "1M",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Converts a UTC ISO 8601 `text` fixture to Unix milliseconds.
    fn utc(text: &str) -> u64 {
        text.parse::<Timestamp>()
            .unwrap()
            .as_millisecond()
            .try_into()
            .unwrap()
    }

    /// Keeps historical paging and recovery aligned to variable-length months.
    #[test]
    fn counts_calendar_months_across_february() {
        let start = utc("2024-01-01T00:00:00Z");
        let leap_feb = utc("2024-02-01T00:00:00Z");
        let march = utc("2024-03-01T00:00:00Z");
        assert_eq!(Timeframe::Month.floor(march - 1), Some(leap_feb));
        assert_eq!(Timeframe::Month.end_of(leap_feb), Some(march));
        assert_eq!(Timeframe::Month.count(start, march), Some(2));
        assert_eq!(Timeframe::Month.newest_window(march, 2), Some(start));
        assert_eq!(Timeframe::Month.ceil(leap_feb - 1), Some(leap_feb));
    }

    /// Serializes every contract token in the schema's order and aligns the
    /// seconds and odd-minute intervals to the UTC epoch grid.
    #[test]
    fn covers_every_contract_token() {
        let tokens: Vec<String> = Timeframe::ALL.iter().map(ToString::to_string).collect();
        assert_eq!(
            tokens,
            [
                "1s", "5s", "15s", "30s", "1m", "3m", "5m", "10m", "15m", "30m", "45m", "1h", "2h",
                "4h", "6h", "8h", "12h", "1d", "1w", "1M"
            ]
        );
        for timeframe in Timeframe::ALL {
            let json = serde_json::to_string(&timeframe).unwrap();
            assert_eq!(serde_json::from_str::<Timeframe>(&json).unwrap(), timeframe);
        }
        assert!(Timeframe::SECONDS.iter().all(|tf| tf.is_seconds()));
        assert!(!Timeframe::MINUTE_AND_ABOVE.iter().any(|tf| tf.is_seconds()));
        assert_eq!(
            Timeframe::FortyFiveMinutes.floor(2_700_001),
            Some(2_700_000)
        );
        assert_eq!(Timeframe::FiveSeconds.end_of(10_000), Some(15_000));
        assert_eq!(Timeframe::TenMinutes.duration_ms(), Some(600_000));
        assert_eq!(Timeframe::Month.duration_ms(), None);
    }

    /// Aligns weeks to Mondays, including a query starting at the epoch.
    #[test]
    fn aligns_weeks_with_monday() {
        let monday = u64::try_from(MONDAY_MS).unwrap();
        assert_eq!(Timeframe::Week.floor(0), None);
        assert_eq!(Timeframe::Week.ceil(0), Some(monday));
        assert_eq!(Timeframe::Week.floor(monday + 3_600_000), Some(monday));
        let following = utc("1970-01-12T00:00:00Z");
        assert_eq!(Timeframe::Week.end_of(monday), Some(following));
        assert_eq!(Timeframe::Week.newest_window(following, 5), Some(monday));
    }
}
