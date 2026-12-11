// SPDX-License-Identifier: MIT
//! Visibility on intervals (drawing schema 2, contract `StudyIntervals`).
//!
//! A drawing may be limited to some chart intervals: per unit (seconds,
//! minutes, hours, days, weeks, months) the unit is on or off and, when
//! on, shown from one count to another, both inclusive. A drawing without
//! [`Intervals`] shows on every interval.
//!
//! Chart timeframes are a count and a unit suffix: `30s`, `15m`, `4h`, `1d`,
//! `1w`, `1M`. A timeframe this crate cannot read is treated as shown
//! (visibility fails open), so an unknown chart never hides drawings.

use serde::{Deserialize, Serialize};

/// The smallest count a range may name.
pub const MIN_COUNT: u16 = 1;

/// The largest count a range may name (contract maximum).
pub const MAX_COUNT: u16 = 366;

/// An interval unit, in the contract's (and the dialog's) order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntervalUnit {
    /// Seconds (`s`).
    Seconds,
    /// Minutes (`m`).
    Minutes,
    /// Hours (`h`).
    Hours,
    /// Days (`d`).
    Days,
    /// Weeks (`w`).
    Weeks,
    /// Months (`M`).
    Months,
}

impl IntervalUnit {
    /// Every unit, in contract order.
    pub const ALL: [IntervalUnit; 6] = [
        IntervalUnit::Seconds,
        IntervalUnit::Minutes,
        IntervalUnit::Hours,
        IntervalUnit::Days,
        IntervalUnit::Weeks,
        IntervalUnit::Months,
    ];

    /// Returns the contract key (`seconds` ... `months`).
    pub const fn key(self) -> &'static str {
        match self {
            IntervalUnit::Seconds => "seconds",
            IntervalUnit::Minutes => "minutes",
            IntervalUnit::Hours => "hours",
            IntervalUnit::Days => "days",
            IntervalUnit::Weeks => "weeks",
            IntervalUnit::Months => "months",
        }
    }

    /// Returns the largest count of the unit a whole range spans (seconds
    /// 59, minutes 59, hours 24, days 366, weeks 52, months 12).
    pub const fn limit(self) -> u16 {
        match self {
            IntervalUnit::Seconds | IntervalUnit::Minutes => 59,
            IntervalUnit::Hours => 24,
            IntervalUnit::Days => 366,
            IntervalUnit::Weeks => 52,
            IntervalUnit::Months => 12,
        }
    }

    /// Returns the unit of a timeframe suffix (`s`, `m`, `h`, `d`, `w`,
    /// `M`).
    pub const fn from_suffix(suffix: char) -> Option<IntervalUnit> {
        match suffix {
            's' => Some(IntervalUnit::Seconds),
            'm' => Some(IntervalUnit::Minutes),
            'h' => Some(IntervalUnit::Hours),
            'd' => Some(IntervalUnit::Days),
            'w' => Some(IntervalUnit::Weeks),
            'M' => Some(IntervalUnit::Months),
            _ => None,
        }
    }
}

/// Splits a chart timeframe such as `15m` into its unit and count; `None`
/// unless it is a positive decimal count followed by a unit suffix.
pub fn parse_timeframe(timeframe: &str) -> Option<(IntervalUnit, u32)> {
    let suffix = timeframe.chars().last()?;
    let unit = IntervalUnit::from_suffix(suffix)?;
    let digits = &timeframe[..timeframe.len() - suffix.len_utf8()];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let count: u32 = digits.parse().ok()?;
    (count >= 1).then_some((unit, count))
}

/// Whether drawings show on one unit's intervals, and from which count to
/// which (contract `StudyIntervalRange`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntervalRange {
    /// Whether the unit's intervals show the drawing at all.
    pub enabled: bool,
    /// The first count shown (inclusive).
    pub from: u16,
    /// The last count shown (inclusive).
    pub to: u16,
}

impl IntervalRange {
    /// Returns the enabled range over the whole unit.
    pub const fn whole(unit: IntervalUnit) -> IntervalRange {
        IntervalRange {
            enabled: true,
            from: MIN_COUNT,
            to: unit.limit(),
        }
    }

    /// Returns whether both counts are within the contract limits.
    pub const fn is_valid(&self) -> bool {
        self.from >= MIN_COUNT
            && self.from <= MAX_COUNT
            && self.to >= MIN_COUNT
            && self.to <= MAX_COUNT
    }

    /// Returns whether the range shows `count`.
    pub fn shows(&self, count: u32) -> bool {
        self.enabled && u32::from(self.from) <= count && count <= u32::from(self.to)
    }
}

/// The intervals a drawing shows on (contract `StudyIntervals`). Fields
/// serialize in contract order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intervals {
    /// Second intervals.
    pub seconds: IntervalRange,
    /// Minute intervals.
    pub minutes: IntervalRange,
    /// Hour intervals.
    pub hours: IntervalRange,
    /// Day intervals.
    pub days: IntervalRange,
    /// Week intervals.
    pub weeks: IntervalRange,
    /// Month intervals.
    pub months: IntervalRange,
}

impl Intervals {
    /// Returns every unit enabled over its whole range (shows everywhere).
    pub const fn all() -> Intervals {
        Intervals {
            seconds: IntervalRange::whole(IntervalUnit::Seconds),
            minutes: IntervalRange::whole(IntervalUnit::Minutes),
            hours: IntervalRange::whole(IntervalUnit::Hours),
            days: IntervalRange::whole(IntervalUnit::Days),
            weeks: IntervalRange::whole(IntervalUnit::Weeks),
            months: IntervalRange::whole(IntervalUnit::Months),
        }
    }

    /// Returns visibility on `timeframe` only: its unit enabled from and to
    /// its count, every other unit off over its whole range. `None` for a
    /// timeframe [`parse_timeframe`] cannot read or a count above
    /// [`MAX_COUNT`]. This is what the schema 1 → 2 upgrade makes of a
    /// drawing's `timeframe`.
    pub fn only(timeframe: &str) -> Option<Intervals> {
        let (unit, count) = parse_timeframe(timeframe)?;
        let count = u16::try_from(count).ok().filter(|c| *c <= MAX_COUNT)?;
        let mut intervals = Intervals::all();
        for other in IntervalUnit::ALL {
            intervals.range_mut(other).enabled = false;
        }
        *intervals.range_mut(unit) = IntervalRange {
            enabled: true,
            from: count,
            to: count,
        };
        Some(intervals)
    }

    /// Returns the range of `unit`.
    pub const fn range(&self, unit: IntervalUnit) -> &IntervalRange {
        match unit {
            IntervalUnit::Seconds => &self.seconds,
            IntervalUnit::Minutes => &self.minutes,
            IntervalUnit::Hours => &self.hours,
            IntervalUnit::Days => &self.days,
            IntervalUnit::Weeks => &self.weeks,
            IntervalUnit::Months => &self.months,
        }
    }

    /// Returns the range of `unit` for changing.
    pub fn range_mut(&mut self, unit: IntervalUnit) -> &mut IntervalRange {
        match unit {
            IntervalUnit::Seconds => &mut self.seconds,
            IntervalUnit::Minutes => &mut self.minutes,
            IntervalUnit::Hours => &mut self.hours,
            IntervalUnit::Days => &mut self.days,
            IntervalUnit::Weeks => &mut self.weeks,
            IntervalUnit::Months => &mut self.months,
        }
    }

    /// Returns whether every range is within the contract limits.
    pub fn is_valid(&self) -> bool {
        IntervalUnit::ALL
            .into_iter()
            .all(|unit| self.range(unit).is_valid())
    }

    /// Returns whether a drawing with these intervals shows on chart
    /// `timeframe`: its unit is enabled and its count within the range. A
    /// timeframe that cannot be read shows (fails open).
    pub fn shows(&self, timeframe: &str) -> bool {
        match parse_timeframe(timeframe) {
            Some((unit, count)) => self.range(unit).shows(count),
            None => true,
        }
    }
}

/// Returns whether a drawing scoped to `timeframe` (schema 1's single
/// timeframe, `None` = all) with `intervals` (`None` = all) shows on chart
/// timeframe `chart`.
pub fn shown_on(timeframe: Option<&str>, intervals: Option<&Intervals>, chart: &str) -> bool {
    timeframe.is_none_or(|own| own == chart) && intervals.is_none_or(|i| i.shows(chart))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Timeframes split into unit and count; anything else is refused.
    #[test]
    fn parses_timeframes() {
        assert_eq!(parse_timeframe("30s"), Some((IntervalUnit::Seconds, 30)));
        assert_eq!(parse_timeframe("15m"), Some((IntervalUnit::Minutes, 15)));
        assert_eq!(parse_timeframe("4h"), Some((IntervalUnit::Hours, 4)));
        assert_eq!(parse_timeframe("1d"), Some((IntervalUnit::Days, 1)));
        assert_eq!(parse_timeframe("1w"), Some((IntervalUnit::Weeks, 1)));
        assert_eq!(parse_timeframe("1M"), Some((IntervalUnit::Months, 1)));
        for bad in ["", "m", "0m", "-1m", "1x", "1.5h", " 1h", "1H", "1é"] {
            assert_eq!(parse_timeframe(bad), None, "{bad:?}");
        }
    }

    /// Each unit shows its counts within the range, edges included.
    #[test]
    fn shows_each_unit_within_its_range() {
        for (unit, suffix) in IntervalUnit::ALL
            .into_iter()
            .zip(["s", "m", "h", "d", "w", "M"])
        {
            let mut intervals = Intervals::all();
            assert!(intervals.shows(&format!("1{suffix}")));
            assert!(intervals.shows(&format!("{}{suffix}", unit.limit())));
            *intervals.range_mut(unit) = IntervalRange {
                enabled: true,
                from: 2,
                to: 5,
            };
            assert!(!intervals.shows(&format!("1{suffix}")), "{unit:?}");
            assert!(intervals.shows(&format!("2{suffix}")), "{unit:?}");
            assert!(intervals.shows(&format!("5{suffix}")), "{unit:?}");
            assert!(!intervals.shows(&format!("6{suffix}")), "{unit:?}");
            intervals.range_mut(unit).enabled = false;
            assert!(!intervals.shows(&format!("3{suffix}")), "{unit:?}");
            // Other units are not affected.
            let other = if unit == IntervalUnit::Days {
                "1h"
            } else {
                "1d"
            };
            assert!(intervals.shows(other));
        }
        assert!(Intervals::all().shows("weird"), "unknown timeframes show");
    }

    /// `only` keeps a single timeframe; `shown_on` combines both scopes.
    #[test]
    fn only_and_shown_on() {
        let four_hours = Intervals::only("4h").unwrap();
        assert!(four_hours.shows("4h"));
        assert!(!four_hours.shows("1h"));
        assert!(!four_hours.shows("4d"));
        assert_eq!(
            four_hours.minutes,
            IntervalRange {
                enabled: false,
                from: 1,
                to: 59
            }
        );
        assert_eq!(Intervals::only("1x"), None);
        assert_eq!(Intervals::only("367d"), None);
        assert!(shown_on(None, None, "1m"));
        assert!(shown_on(Some("1m"), None, "1m"));
        assert!(!shown_on(Some("5m"), None, "1m"));
        assert!(!shown_on(None, Some(&four_hours), "1m"));
        assert!(shown_on(None, Some(&four_hours), "4h"));
    }

    /// Ranges outside 1..=366 are invalid; serialization follows the
    /// contract.
    #[test]
    fn validates_and_serializes() {
        assert!(Intervals::all().is_valid());
        let mut bad = Intervals::all();
        bad.days.to = 367;
        assert!(!bad.is_valid());
        bad.days.to = 0;
        assert!(!bad.is_valid());
        let json = serde_json::to_string(&Intervals::only("1M").unwrap()).unwrap();
        assert!(json.starts_with(r#"{"seconds":{"enabled":false,"from":1,"to":59},"#));
        assert!(json.ends_with(r#""months":{"enabled":true,"from":1,"to":1}}"#));
        let back: Intervals = serde_json::from_str(&json).unwrap();
        assert_eq!(back, Intervals::only("1M").unwrap());
        assert!(serde_json::from_str::<Intervals>(r#"{"seconds":{}}"#).is_err());
    }
}
