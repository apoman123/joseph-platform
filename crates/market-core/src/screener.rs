// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pure screener arithmetic: fixed metrics, column series and filters, a
//! port of the Python Market service's `joseph/screening/measure.py`
//! operation for operation, so both services give the same numbers and
//! the same rows.
//!
//! Every column of a screened instrument is a [`Series`]: its values on the
//! last [`KEEP`] bars, oldest first, and whether the last bar is still
//! forming. The fixed columns come from daily bars ([`fixed_series`]),
//! value columns from a script's plot or alert events ([`plot_series`],
//! [`alert_series`]). [`passes`] evaluates one filter on them; its cross
//! rule follows OpenTern's screener (`crates/app/src/screener.rs`,
//! `Row::meets`, commit 3b1e4d7c, MIT).

use serde_json::Value;

/// Values kept per column: a cross 20 bars back, its previous bar, and one
/// more when a forming bar is left out.
pub const KEEP: usize = 22;
/// One day in milliseconds.
pub const DAY_MS: i64 = 86_400_000;
/// Fixed column ids in display order.
pub const FIXED_COLUMNS: [&str; 10] = [
    "price",
    "change",
    "change_pct",
    "volume",
    "perf_1w",
    "perf_1m",
    "perf_3m",
    "perf_6m",
    "perf_ytd",
    "perf_1y",
];
/// Performance columns measured back a number of calendar months.
const MONTHS: [(&str, i64); 4] = [
    ("perf_1m", 1),
    ("perf_3m", 3),
    ("perf_6m", 6),
    ("perf_1y", 12),
];

/// A column's recent values.
#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    /// Values of the last bars, oldest first; None where missing.
    pub values: Vec<Option<f64>>,
    /// Whether the last value belongs to a bar still forming.
    pub forming: bool,
}

impl Series {
    /// Returns a series of `values` whose last bar is `forming`.
    pub fn new(values: Vec<Option<f64>>, forming: bool) -> Self {
        Self { values, forming }
    }

    /// Returns the last value, None when there is none.
    pub fn latest(&self) -> Option<f64> {
        self.values.last().copied().flatten()
    }
}

/// Reads a finite number from JSON `value` (booleans are not numbers).
fn finite(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

/// Keeps a finite `number`.
fn keep(number: f64) -> Option<f64> {
    number.is_finite().then_some(number)
}

/// Returns the change from `then` to `now` in percent, None when either
/// is missing or `then` is zero.
fn pct(now: Option<f64>, then: Option<f64>) -> Option<f64> {
    match (now, then) {
        (Some(now), Some(then)) if then != 0.0 => keep((now - then) / then * 100.0),
        _ => None,
    }
}

/// Converts `days` since 1970-01-01 to a proleptic Gregorian
/// `(year, month, day)`.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    // Python's floor division of the shifted value, kept as written.
    let era = (if z >= 0 { z } else { z - 146_096 }).div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Converts the date `year`-`month`-`day` to days since 1970-01-01.
fn days_of(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }).div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Returns the number of days of `month` in `year`.
fn month_days(year: i64, month: i64) -> i64 {
    if month == 12 {
        days_of(year + 1, 1, 1) - days_of(year, 12, 1)
    } else {
        days_of(year, month + 1, 1) - days_of(year, month, 1)
    }
}

/// Moves UTC time `time_ms` back `months` calendar months, clamping the
/// day to the target month's length and keeping the time of day.
pub fn months_back(time_ms: i64, months: i64) -> i64 {
    let days = time_ms.div_euclid(DAY_MS);
    let of_day = time_ms.rem_euclid(DAY_MS);
    let (year, month, day) = civil(days);
    let index = year * 12 + (month - 1) - months;
    let (year, month) = (index.div_euclid(12), index.rem_euclid(12) + 1);
    let day = day.min(month_days(year, month));
    days_of(year, month, day) * DAY_MS + of_day
}

/// Returns January 1, 00:00 UTC of the year of `time_ms`.
pub fn year_start(time_ms: i64) -> i64 {
    let (year, _, _) = civil(time_ms.div_euclid(DAY_MS));
    days_of(year, 1, 1) * DAY_MS
}

/// Returns the close of the last bar starting at or before `target`, None
/// when no bar starts that early.
fn reference(starts: &[i64], closes: &[Option<f64>], target: i64) -> Option<f64> {
    let index = starts.partition_point(|start| *start <= target);
    index.checked_sub(1).and_then(|index| closes[index])
}

/// Measures the fixed columns from daily `bars` (bar records, oldest
/// first, the last possibly forming), over the last [`KEEP`] bars, in
/// [`FIXED_COLUMNS`] order.
///
/// `price` is the close, `change` and `change_pct` compare it with the
/// previous bar's close, `volume` is the bar's volume, and each
/// performance column compares the close with the close of the last bar
/// starting at or before the same time 7 days (`perf_1w`) or 1, 3, 6 or
/// 12 calendar months earlier; `perf_ytd` uses the last bar starting
/// before January 1 of the bar's year (UTC).
pub fn fixed_series(bars: &[Value]) -> Vec<(&'static str, Series)> {
    let starts: Vec<i64> = bars
        .iter()
        .map(|bar| bar["time_ms"].as_i64().unwrap_or_default())
        .collect();
    let closes: Vec<Option<f64>> = bars.iter().map(|bar| finite(&bar["close"])).collect();
    let volumes: Vec<Option<f64>> = bars.iter().map(|bar| finite(&bar["volume"])).collect();
    let first = bars.len().saturating_sub(KEEP);
    let forming = bars.last().is_some_and(|bar| bar["is_final"] == false);
    let mut columns: Vec<(&'static str, Vec<Option<f64>>)> = FIXED_COLUMNS
        .iter()
        .map(|column| (*column, Vec::new()))
        .collect();
    let mut put = |column: &str, value: Option<f64>| {
        if let Some((_, values)) = columns.iter_mut().find(|(id, _)| *id == column) {
            values.push(value);
        }
    };
    for index in first..bars.len() {
        let close = closes[index];
        let previous = index.checked_sub(1).and_then(|before| closes[before]);
        let start = starts[index];
        put("price", close);
        put(
            "change",
            match (close, previous) {
                (Some(close), Some(previous)) => keep(close - previous),
                _ => None,
            },
        );
        put("change_pct", pct(close, previous));
        put("volume", volumes[index]);
        put(
            "perf_1w",
            pct(close, reference(&starts, &closes, start - 7 * DAY_MS)),
        );
        for (column, months) in MONTHS {
            let target = months_back(start, months);
            put(column, pct(close, reference(&starts, &closes, target)));
        }
        put(
            "perf_ytd",
            pct(close, reference(&starts, &closes, year_start(start) - 1)),
        );
    }
    columns
        .into_iter()
        .map(|(column, values)| (column, Series::new(values, forming)))
        .collect()
}

/// Keeps the last [`KEEP`] values of a plot's `points` (`time_ms`,
/// `value`), oldest first; `forming` tells whether the run's last bar is
/// forming.
pub fn plot_series(values: &[Option<f64>], forming: bool) -> Series {
    let first = values.len().saturating_sub(KEEP);
    Series::new(
        values[first..]
            .iter()
            .map(|value| value.filter(|number| number.is_finite()))
            .collect(),
        forming,
    )
}

/// Reads alert condition `name` as 1 on the bars (of `starts`, oldest
/// first) where one of `alerts` (`(name, time_ms)`) fired, else 0, over
/// the last [`KEEP`] bars.
pub fn alert_series(starts: &[i64], alerts: &[(String, i64)], name: &str, forming: bool) -> Series {
    let fired: std::collections::HashSet<i64> = alerts
        .iter()
        .filter(|(event, _)| event == name)
        .map(|(_, time)| *time)
        .collect();
    let first = starts.len().saturating_sub(KEEP);
    Series::new(
        starts[first..]
            .iter()
            .map(|start| Some(if fired.contains(start) { 1.0 } else { 0.0 }))
            .collect(),
        forming,
    )
}

/// Returns `series`' values without a forming last bar when `closed`.
fn trimmed(series: &Series, closed: bool) -> &[Option<f64>] {
    if closed && series.forming && !series.values.is_empty() {
        &series.values[..series.values.len() - 1]
    } else {
        &series.values
    }
}

/// Returns the value `offset` bars before the latest of `values`.
fn back(values: &[Option<f64>], offset: usize) -> Option<f64> {
    values
        .len()
        .checked_sub(offset + 1)
        .and_then(|index| values[index])
}

/// One filter: an operator and what it compares with.
#[derive(Clone, Copy, Debug)]
pub struct Rule<'a> {
    /// Operator: `above`, `below`, `at_least`, `at_most`, `equal`,
    /// `not_equal`, `between`, `outside`, `crossed_above` or
    /// `crossed_below`.
    pub op: &'a str,
    /// Number to compare with, or the lower bound of a range.
    pub value: Option<f64>,
    /// Upper bound of `between` and `outside`.
    pub value2: Option<f64>,
    /// Bars a cross may be found on.
    pub within: usize,
    /// Whether forming bars are left out.
    pub closed: bool,
}

/// Evaluates `rule` on the filtered column `left` (None when it has
/// none) against `right`, the other column when the filter compares two.
///
/// Comparisons read the latest value (the latest closed one with
/// `closed`); a cross is found when on one of the last `within` bars the
/// column is above (below) the other side and on the bar before at or
/// below (at or above) it. The other side is `right`'s value on the same
/// bar counted back from each series' latest bar, or `value`. A missing
/// value never passes.
pub fn passes(rule: &Rule<'_>, left: Option<&Series>, right: Option<&Series>) -> bool {
    let Some(left) = left else {
        return false;
    };
    let mine = trimmed(left, rule.closed);
    let theirs = right.map(|series| trimmed(series, rule.closed));
    let other = |offset: usize| match theirs {
        None => rule.value,
        Some(values) => back(values, offset),
    };
    let now = back(mine, 0);
    if matches!(rule.op, "crossed_above" | "crossed_below") {
        for offset in 0..rule.within {
            let (Some(a), Some(b), Some(p), Some(q)) = (
                back(mine, offset),
                other(offset),
                back(mine, offset + 1),
                other(offset + 1),
            ) else {
                continue;
            };
            if rule.op == "crossed_above" && a > b && p <= q {
                return true;
            }
            if rule.op == "crossed_below" && a < b && p >= q {
                return true;
            }
        }
        return false;
    }
    let Some(now) = now else {
        return false;
    };
    match rule.op {
        "between" => {
            matches!((rule.value, rule.value2), (Some(low), Some(high)) if low <= now && now <= high)
        }
        "outside" => {
            matches!((rule.value, rule.value2), (Some(low), Some(high)) if now < low || now > high)
        }
        op => {
            let Some(target) = other(0) else {
                return false;
            };
            match op {
                "above" => now > target,
                "below" => now < target,
                "at_least" => now >= target,
                "at_most" => now <= target,
                "equal" => now == target,
                _ => now != target,
            }
        }
    }
}

/// Tests mirroring the Python service's `tests/unit/screening/test_measure.py`.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 2026-01-01T00:00:00Z.
    const START: i64 = 1_767_225_600_000;

    /// Builds daily bar records with `closes` from `start`; the last is
    /// forming when `forming`.
    fn daily(closes: &[f64], start: i64, forming: bool) -> Vec<Value> {
        closes
            .iter()
            .enumerate()
            .map(|(index, close)| {
                json!({
                    "time_ms": start + index as i64 * DAY_MS,
                    "close": close,
                    "volume": 10.0 * (index + 1) as f64,
                    "is_final": !(forming && index == closes.len() - 1),
                })
            })
            .collect()
    }

    /// Builds a series of `values`.
    fn series(values: &[Option<f64>], forming: bool) -> Series {
        Series::new(values.to_vec(), forming)
    }

    /// Builds a rule.
    fn rule(op: &str, value: Option<f64>, within: usize, closed: bool) -> Rule<'_> {
        Rule {
            op,
            value,
            value2: None,
            within,
            closed,
        }
    }

    /// Returns the series of fixed column `id`.
    fn column<'a>(columns: &'a [(&str, Series)], id: &str) -> &'a Series {
        &columns.iter().find(|(name, _)| *name == id).unwrap().1
    }

    /// Asserts that `a` and `b` agree within 1e-9.
    fn close_to(a: Option<f64>, b: f64) {
        assert!((a.unwrap() - b).abs() < 1e-9, "{a:?} != {b}");
    }

    /// March 31 one month back is February 28 (29 in a leap year).
    #[test]
    fn months_back_clamps_the_day() {
        assert_eq!(months_back(1_774_915_200_000, 1), 1_772_236_800_000);
        assert_eq!(months_back(1_711_843_200_000, 1), 1_709_164_800_000);
        assert_eq!(
            months_back(START + 3_600_000, 12),
            1_735_689_600_000 + 3_600_000
        );
        assert_eq!(year_start(START + 40 * DAY_MS), START);
    }

    /// Price, change, volume and performance read the daily closes.
    #[test]
    fn fixed_columns_from_daily_bars() {
        let closes: Vec<f64> = (0..400).map(|index| 100.0 + f64::from(index)).collect();
        let columns = fixed_series(&daily(&closes, START - 380 * DAY_MS, false));
        let ids: Vec<&str> = columns.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, FIXED_COLUMNS);
        assert_eq!(column(&columns, "price").values.len(), KEEP);
        assert_eq!(column(&columns, "price").latest(), Some(499.0));
        assert_eq!(column(&columns, "change").latest(), Some(1.0));
        close_to(column(&columns, "change_pct").latest(), 100.0 / 498.0);
        assert_eq!(column(&columns, "volume").latest(), Some(4000.0));
        close_to(
            column(&columns, "perf_1w").latest(),
            (499.0 - 492.0) / 492.0 * 100.0,
        );
        close_to(
            column(&columns, "perf_ytd").latest(),
            (499.0 - 479.0) / 479.0 * 100.0,
        );
        close_to(
            column(&columns, "perf_1y").latest(),
            (499.0 - 134.0) / 134.0 * 100.0,
        );
    }

    /// Without a bar a year back the 1Y performance is missing.
    #[test]
    fn short_history_leaves_performance_missing() {
        let columns = fixed_series(&daily(&[10.0, 11.0], START, true));
        assert_eq!(column(&columns, "perf_1y").values, [None, None]);
        assert_eq!(column(&columns, "change").values, [None, Some(1.0)]);
        assert!(column(&columns, "price").forming);
    }

    /// An alertcondition column is 1 where its condition fired.
    #[test]
    fn alert_series_marks_the_bars_that_fired() {
        let alerts = [("Up".to_owned(), 2), ("Down".to_owned(), 3)];
        assert_eq!(
            alert_series(&[1, 2, 3], &alerts, "Up", false).values,
            [Some(0.0), Some(1.0), Some(0.0)]
        );
    }

    /// Comparisons read the latest value; a missing value never passes.
    #[test]
    fn comparisons() {
        let rsi = series(&[Some(40.0), Some(65.0)], false);
        let check =
            |op: &str, value: f64| passes(&rule(op, Some(value), 1, false), Some(&rsi), None);
        assert!(check("above", 60.0));
        assert!(!check("below", 60.0));
        assert!(check("at_least", 65.0));
        assert!(check("at_most", 65.0));
        assert!(check("equal", 65.0));
        assert!(check("not_equal", 64.0));
        let range = |op, low, high| Rule {
            value2: Some(high),
            ..rule(op, Some(low), 1, false)
        };
        assert!(passes(&range("between", 60.0, 70.0), Some(&rsi), None));
        assert!(passes(&range("outside", 70.0, 80.0), Some(&rsi), None));
        assert!(!passes(
            &rule("above", Some(0.0), 1, false),
            Some(&series(&[None], false)),
            None
        ));
        assert!(!passes(&rule("above", Some(0.0), 1, false), None, None));
    }

    /// A cross is fresh: below or at the level on the bar before.
    #[test]
    fn crosses_against_a_value() {
        let up = rule("crossed_above", Some(60.0), 1, false);
        let fresh = series(&[Some(50.0), Some(55.0), Some(58.0), Some(63.0)], false);
        let already = series(&[Some(61.0), Some(64.0), Some(66.0), Some(70.0)], false);
        let touched = series(&[Some(55.0), Some(60.0), Some(62.0)], false);
        assert!(passes(&up, Some(&fresh), None));
        assert!(!passes(&up, Some(&already), None));
        assert!(passes(&up, Some(&touched), None));
        let down = series(&[Some(75.0), Some(72.0), Some(68.0)], false);
        assert!(passes(
            &rule("crossed_below", Some(70.0), 1, false),
            Some(&down),
            None
        ));
    }

    /// A cross three bars back passes with `within` 3 or more.
    #[test]
    fn a_cross_within_the_last_bars() {
        let rsi = series(
            &[Some(50.0), Some(58.0), Some(62.0), Some(64.0), Some(66.0)],
            false,
        );
        assert!(!passes(
            &rule("crossed_above", Some(60.0), 2, false),
            Some(&rsi),
            None
        ));
        assert!(passes(
            &rule("crossed_above", Some(60.0), 3, false),
            Some(&rsi),
            None
        ));
    }

    /// With `closed` a forming bar's cross does not count yet.
    #[test]
    fn closed_bars_leave_out_the_forming_one() {
        let forming_cross = series(&[Some(50.0), Some(55.0), Some(61.0)], true);
        assert!(!passes(
            &rule("crossed_above", Some(60.0), 1, true),
            Some(&forming_cross),
            None
        ));
        assert!(passes(
            &rule("crossed_above", Some(60.0), 1, false),
            Some(&forming_cross),
            None
        ));
        let closed_cross = series(&[Some(55.0), Some(61.0), Some(59.0)], true);
        assert!(passes(
            &rule("crossed_above", Some(60.0), 1, true),
            Some(&closed_cross),
            None
        ));
    }

    /// Columns align from their latest bars back.
    #[test]
    fn against_another_column() {
        let rsi = series(&[Some(40.0), Some(48.0), Some(55.0)], false);
        let average = series(&[Some(45.0), Some(50.0), Some(52.0)], false);
        assert!(passes(
            &rule("crossed_above", None, 1, false),
            Some(&rsi),
            Some(&average)
        ));
        assert!(!passes(
            &rule("below", None, 1, false),
            Some(&rsi),
            Some(&average)
        ));
        assert!(passes(
            &rule("above", None, 1, false),
            Some(&rsi),
            Some(&average)
        ));
        assert!(!passes(
            &rule("above", None, 1, false),
            Some(&rsi),
            Some(&series(&[], false))
        ));
    }
}
