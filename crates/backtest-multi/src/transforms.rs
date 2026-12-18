// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Time and series primitives shared by every aggregate section: UTC
//! epoch-millisecond to [`Timestamp`] conversion, equity-curve to simple
//! returns, the pooled (summed) equity curve, and the calendar bucket keys
//! behind the Daily/Weekly/Monthly/Yearly breakdowns.

use std::collections::HashMap;

use joseph_backtest_analytics::Timestamp;

use crate::request::InstrumentRun;

/// Calendar `(year, month, day)` from `days` since the unix epoch
/// (proleptic Gregorian; Howard Hinnant's `civil_from_days`).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Converts an epoch-millisecond UTC instant to an analytics [`Timestamp`].
///
/// # Panics
///
/// Panics only when the millisecond value maps outside the timestamp grammar
/// (year/month/day/time ranges); real backtest instants never do.
pub fn epoch_ms_to_timestamp(ms: i64) -> Timestamp {
    let secs = ms.div_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let h = tod / 3_600;
    let mi = (tod % 3_600) / 60;
    let s = tod % 60;
    Timestamp::parse(&format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        y, m, d, h, mi, s
    ))
    .expect("epoch milliseconds always map to a parseable UTC instant")
}

/// Simple returns between consecutive equity points: `r[i] = e[i+1]/e[i] - 1`.
///
/// Length `points.len() - 1`; empty for fewer than two points. A non-positive
/// denominator yields `0.0` (equity is positive in a sane run).
pub fn equity_to_returns(points: &[(i64, f64)]) -> Vec<f64> {
    if points.len() < 2 {
        return Vec::new();
    }
    points
        .windows(2)
        .map(|w| {
            if w[0].1 <= 0.0 {
                0.0
            } else {
                w[1].1 / w[0].1 - 1.0
            }
        })
        .collect()
}

/// The pooled equity curve: at every instant any instrument reports equity,
/// the sum of all instruments' equity there. Each instrument is forward
/// filled across gaps and contributes nothing before its first bar, so the
/// pool only ever adds real, aligned equity.
///
/// Returns `(timestamps_ms, pooled_equity)` sorted oldest first.
pub fn pooled_equity(instruments: &[InstrumentRun]) -> (Vec<i64>, Vec<f64>) {
    let mut all_ts: Vec<i64> = instruments
        .iter()
        .flat_map(|i| i.equity_curve.iter().map(|&(t, _)| t))
        .collect();
    all_ts.sort_unstable();
    all_ts.dedup();
    if all_ts.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut pooled = vec![0.0; all_ts.len()];
    for inst in instruments {
        let by_time: HashMap<i64, f64> = inst.equity_curve.iter().cloned().collect();
        let mut last: Option<f64> = None;
        for (idx, &t) in all_ts.iter().enumerate() {
            if let Some(&e) = by_time.get(&t) {
                last = Some(e);
            }
            if let Some(e) = last {
                pooled[idx] += e;
            }
        }
    }
    (all_ts, pooled)
}

/// `"YYYY-MM-DD"` bucket key for the Daily breakdown.
pub fn day_key(ms: i64) -> String {
    epoch_ms_to_timestamp(ms).date_iso()
}

/// Week bucket key: the `"YYYY-MM-DD"` of the ISO Monday of the week the
/// instant falls in. Weeks run Monday through Sunday.
pub fn week_key(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let dow = (days + 3).rem_euclid(7); // 1970-01-01 was a Thursday: Mon=0..Sun=6
    let monday = days - dow;
    let (y, m, d) = civil_from_days(monday);
    format!("{:04}-{:02}-{:02}", y, m, d)
}

/// `"YYYY-MM"` bucket key for the Monthly breakdown.
pub fn month_key(ms: i64) -> String {
    epoch_ms_to_timestamp(ms).year_month()
}

/// `"YYYY"` bucket key for the Yearly breakdown.
pub fn year_key(ms: i64) -> String {
    let ts = epoch_ms_to_timestamp(ms);
    format!("{:04}", ts.year())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::InstrumentRun;

    fn inst(id: &str, curve: Vec<(i64, f64)>) -> InstrumentRun {
        InstrumentRun {
            instrument_id: id.to_string(),
            venue: "binance".to_string(),
            asset_class: "CRYPTO".to_string(),
            market_type: "spot".to_string(),
            initial_equity: 10_000.0,
            equity_curve: curve,
            trades: Vec::new(),
        }
    }

    #[test]
    fn epoch_ms_to_timestamp_known_instants() {
        let ts = epoch_ms_to_timestamp(0);
        assert_eq!(ts.date_iso(), "1970-01-01");
        let ts = epoch_ms_to_timestamp(1_780_272_000_000);
        assert_eq!(ts.date_iso(), "2026-06-01");
        assert_eq!((ts.year(), ts.month(), ts.day()), (2026, 6, 1));
        let ts =
            epoch_ms_to_timestamp(1_780_272_000_000 + 13 * 3_600_000 + 45 * 60_000 + 30 * 1_000);
        assert_eq!(ts.raw(), "2026-06-01 13:45:30");
    }

    #[test]
    fn bucket_keys() {
        // 2026-06-01 is a Monday: it is day 20_605 from the epoch and
        // 20_605 % 7 == 4, while day 0 (1970-01-01) was a Thursday.
        let monday = 1_780_272_000_000;
        assert_eq!(day_key(monday), "2026-06-01");
        assert_eq!(week_key(monday), "2026-06-01");
        assert_eq!(month_key(monday), "2026-06");
        assert_eq!(year_key(monday), "2026");
        // The following Sunday stays in the same Monday-keyed week.
        let sunday = monday + 6 * 86_400_000;
        assert_eq!(week_key(sunday), "2026-06-01");
        // The next Monday opens a new week.
        let next_monday = monday + 7 * 86_400_000;
        assert_eq!(week_key(next_monday), "2026-06-08");
        // 1970-01-01 was a Thursday; its week began Mon 1969-12-29.
        assert_eq!(week_key(0), "1969-12-29");
    }

    #[test]
    fn equity_to_returns_basic() {
        let pts = vec![(0, 100.0), (1, 110.0), (2, 99.0)];
        let r = equity_to_returns(&pts);
        assert_eq!(r.len(), 2);
        assert!((r[0] - 0.1).abs() < 1e-12);
        assert!((r[1] + 0.1).abs() < 1e-12);
        assert!(equity_to_returns(&[(0, 100.0)]).is_empty());
    }

    #[test]
    fn pooled_equity_sums_and_forward_fills() {
        // A has a gap at t=1; B starts at t=1. The pool forward-fills A and
        // simply omits B before its first bar.
        let a = inst("A", vec![(0, 100.0), (2, 120.0)]);
        let b = inst("B", vec![(1, 50.0), (2, 60.0)]);
        let (ts, pooled) = pooled_equity(&[a, b]);
        assert_eq!(ts, vec![0, 1, 2]);
        // t=0: A only (100). t=1: A filled to 100 + B 50. t=2: 120 + 60.
        assert_eq!(pooled, vec![100.0, 150.0, 180.0]);
    }
}
