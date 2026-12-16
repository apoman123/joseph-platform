// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Time-series building blocks: timestamp parsing, the equity curve, the
//! drawdown series and its per-episode details, the monthly pivot, and the
//! rolling windows the contract's series section needs.
//!
//! Conventions pinned here (all matched against the committed golden
//! fixtures — see the crate root docs):
//!
//! * **Phantom baseline.** The drawdown scan starts from a baseline equity of
//!   1.0 one bar *before* the first observation, so a loss on the very first
//!   bar is a drawdown against the starting equity instead of being hidden by
//!   treating the first close as the peak (quantstats `_get_baseline_value`).
//! * **Drawdown values** are fractions ≤ 0 (`equity / running_peak - 1`);
//!   `±inf` and `-0.0` are normalized to `0.0`.
//! * **Monthly pivot** follows `resample("ME")`: every calendar month between
//!   the first and last observation is emitted (months without observations
//!   get `0.0`), each month's value being the compounded product of its bars.
//! * **Rolling windows** are right-aligned with `min_periods = window`
//!   (pandas default): the output stays `None` until the window is full, and
//!   a `NaN` anywhere inside a window makes that window's value `None`.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use crate::math;

/// An observation timestamp: the raw text as it appears in the input plus the
/// parsed civil date and seconds-of-day used for joins, monthly bucketing and
/// day counts.
///
/// Accepted formats: `YYYY-MM-DD` and `YYYY-MM-DD[ |T]HH:MM:SS[.fraction]`.
/// Ordering joins on the parsed instant (day number, then seconds of day),
/// never on the raw text.
#[derive(Clone, Debug)]
pub struct Timestamp {
    raw: String,
    year: i32,
    month: u32,
    day: u32,
    seconds: u32,
}

impl Timestamp {
    /// Parses a timestamp string; `Err` carries a human-readable reason.
    pub fn parse(raw: &str) -> Result<Timestamp, String> {
        let (date_part, time_part) = match raw.split_once([' ', 'T']) {
            Some((d, t)) => (d, Some(t)),
            None => (raw, None),
        };
        let mut fields = date_part.split('-');
        let year: i32 = fields
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("timestamp {raw:?}: missing year"))?;
        let month: u32 = fields
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("timestamp {raw:?}: missing month"))?;
        let day: u32 = fields
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("timestamp {raw:?}: missing day"))?;
        if fields.next().is_some() {
            return Err(format!("timestamp {raw:?}: too many date fields"));
        }
        if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return Err(format!("timestamp {raw:?}: month/day out of range"));
        }
        let mut seconds = 0u32;
        if let Some(t) = time_part {
            let t = t.split('.').next().unwrap_or(t);
            let mut tf = t.split(':');
            let h: u32 = tf
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("timestamp {raw:?}: missing hour"))?;
            let m: u32 = tf
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("timestamp {raw:?}: missing minute"))?;
            let s: u32 = tf
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("timestamp {raw:?}: missing second"))?;
            if tf.next().is_some() {
                return Err(format!("timestamp {raw:?}: too many time fields"));
            }
            if h > 23 || m > 59 || s > 59 {
                return Err(format!("timestamp {raw:?}: time out of range"));
            }
            seconds = h * 3600 + m * 60 + s;
        }
        Ok(Timestamp {
            raw: raw.to_string(),
            year,
            month,
            day,
            seconds,
        })
    }

    /// The raw timestamp text, as supplied.
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// Calendar year.
    pub fn year(&self) -> i32 {
        self.year
    }

    /// Calendar month, 1-12.
    pub fn month(&self) -> u32 {
        self.month
    }

    /// Calendar day, 1-31.
    pub fn day(&self) -> u32 {
        self.day
    }

    /// Seconds since midnight (time part defaults to 00:00:00).
    pub fn seconds_of_day(&self) -> u32 {
        self.seconds
    }

    /// `"YYYY-MM-DD"` — the shape drawdown-detail rows use for their dates.
    pub fn date_iso(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// `"YYYY-MM"` — the monthly-pivot key shape.
    pub fn year_month(&self) -> String {
        format!("{:04}-{:02}", self.year, self.month)
    }

    /// Days since the unix epoch (proleptic Gregorian), for day counts.
    /// Proleptic-Gregorian epoch seconds (integer; sub-second fractions are
    /// truncated at parse time).
    pub fn epoch_seconds(&self) -> i64 {
        self.day_number() * 86_400 + i64::from(self.seconds)
    }

    pub fn day_number(&self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }
}

impl PartialEq for Timestamp {
    fn eq(&self, other: &Self) -> bool {
        self.day_number() == other.day_number() && self.seconds == other.seconds
    }
}

impl Eq for Timestamp {}

impl PartialOrd for Timestamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Timestamp {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.day_number(), self.seconds).cmp(&(other.day_number(), other.seconds))
    }
}

impl std::hash::Hash for Timestamp {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.day_number().hash(state);
        self.seconds.hash(state);
    }
}

/// Howard Hinnant's `days_from_civil`: days between 1970-01-01 and the given
/// proleptic-Gregorian date.
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let doy = (153 * (i64::from(m) + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Equity curve: `equity[i] = Π(1 + returns[j])` for `j ≤ i`, starting from
/// the implicit base of 1.0. `NaN` returns are treated as flat (multiplier
/// 1.0), matching the `fillna(0)` quantstats applies before compounding.
pub fn equity(returns: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(returns.len());
    let mut eq = 1.0_f64;
    for r in returns {
        let r = if r.is_nan() { 0.0 } else { *r };
        eq *= 1.0 + r;
        out.push(eq);
    }
    out
}

/// Drawdown series (fractions ≤ 0) with the phantom-baseline convention:
/// `dd[i] = equity[i] / max(baseline, equity[0..=i]) - 1`, baseline = 1.0.
/// `±inf` and `-0.0` are normalized to `0.0` (quantstats `to_drawdown_series`).
pub fn drawdown(returns: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(returns.len());
    let mut peak = 1.0_f64;
    for e in equity(returns) {
        peak = peak.max(e);
        let dd = e / peak - 1.0;
        out.push(if dd == 0.0 || !dd.is_finite() {
            0.0
        } else {
            dd
        });
    }
    out
}

/// Maximum drawdown (fraction ≤ 0): the deepest point-to-trough decline,
/// measured against the phantom baseline so an immediate first-bar loss
/// counts. A series that never declines gives `0.0`; empty input gives `0.0`
/// (quantstats `max_drawdown`).
pub fn max_drawdown(returns: &[f64]) -> f64 {
    let mut mdd = 0.0_f64;
    let mut peak = 1.0_f64;
    for e in equity(returns) {
        peak = peak.max(e);
        mdd = mdd.min(e / peak - 1.0);
    }
    mdd
}

/// One drawdown episode, mirroring a quantstats `drawdown_details` row.
/// `max_drawdown` / `max_drawdown_99` are *percent* values (×100), matching
/// the golden fixtures' `"max drawdown"` / `"99% max drawdown"` columns;
/// `days` is inclusive of both endpoint dates.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawdownDetail {
    /// First bar of the episode (`YYYY-MM-DD`).
    pub start: String,
    /// Bar of the deepest decline (`YYYY-MM-DD`); first occurrence on ties.
    pub valley: String,
    /// Last bar of the episode (`YYYY-MM-DD`).
    pub end: String,
    /// Duration in calendar days, `(end - start) + 1`.
    pub days: f64,
    /// Deepest decline in the episode, in percent (negative).
    pub max_drawdown: f64,
    /// Deepest decline excluding the 1% most extreme drawdown bars
    /// (pandas linear-quantile cutoff at 0.99 of `-dd`), in percent.
    /// `NaN` when the cutoff removes every bar.
    pub max_drawdown_99: f64,
}

/// Per-episode drawdown details, in golden-fixture order and with the exact
/// quantstats `drawdown_details` edge behavior:
///
/// * an episode starts at the first non-zero drawdown bar that follows a
///   zero bar; a series that *begins* inside a drawdown gets an extra row
///   anchored at its first bar, but **only** when that inserted start sorts
///   after the first observed episode end —
/// * a series that begins inside a drawdown and never leaves it produces
///   **no rows at all** (the quantstats early-return when no start marker is
///   found); this is pinned by the fixture conventions;
/// * a series that ends inside a drawdown gets its final episode extended to
///   the last bar.
pub fn drawdown_details(ts: &[Timestamp], dd: &[f64]) -> Vec<DrawdownDetail> {
    let n = dd.len();
    if n == 0 {
        return Vec::new();
    }
    debug_assert_eq!(n, ts.len(), "timestamps and drawdowns must align");
    let no_dd: Vec<bool> = dd.iter().map(|x| *x == 0.0).collect();
    // starts = ~no_dd & no_dd.shift(1): first bar after a zero (i == 0 has no
    // predecessor, matching pandas' NaN shift).
    let mut starts: Vec<usize> = (1..n).filter(|&i| !no_dd[i] && no_dd[i - 1]).collect();
    // ends = (no_dd & ~no_dd.shift(1)).shift(-1): each recovery bar moved
    // back one, i.e. the last non-zero bar before recovery.
    let recoveries: Vec<usize> = (1..n).filter(|&j| no_dd[j] && !no_dd[j - 1]).collect();
    let mut ends: Vec<usize> = recoveries.iter().map(|j| j - 1).collect();
    if starts.is_empty() {
        return Vec::new();
    }
    if !ends.is_empty() && starts[0] > ends[0] {
        starts.insert(0, 0);
    }
    if ends.is_empty() || *starts.last().expect("non-empty") > *ends.last().expect("non-empty") {
        ends.push(n - 1);
    }
    starts
        .iter()
        .zip(ends.iter())
        .map(|(&s, &e)| {
            let slice = &dd[s..=e];
            let mut min_i = s;
            for (k, v) in slice.iter().enumerate() {
                if *v < dd[min_i] {
                    min_i = s + k;
                }
            }
            // 99% max drawdown: drop the bars at/above the 0.99 quantile of
            // -dd (pandas `remove_outliers` keeps strictly-below values).
            let neg: Vec<f64> = slice.iter().map(|v| -v).collect();
            let cutoff = math::quantile(&neg, 0.99);
            let kept: Vec<f64> = neg.iter().copied().filter(|v| *v < cutoff).collect();
            let max99 = if kept.is_empty() {
                f64::NAN
            } else {
                -kept.iter().copied().fold(f64::NEG_INFINITY, f64::max) * 100.0
            };
            DrawdownDetail {
                start: ts[s].date_iso(),
                valley: ts[min_i].date_iso(),
                end: ts[e].date_iso(),
                // pandas `(ends[i] - starts[i]).days + 1`: Timedelta.days
                // TRUNCATES to whole days, so an intraday episode crossing
                // midnight counts as 1 day, not 2.
                days: ((ts[e].epoch_seconds() - ts[s].epoch_seconds()) / 86_400 + 1) as f64,
                max_drawdown: slice.iter().copied().fold(f64::INFINITY, f64::min) * 100.0,
                max_drawdown_99: max99,
            }
        })
        .collect()
}

/// Flat monthly pivot `{"YYYY-MM": compounded_return}` following
/// `resample("ME")`: every calendar month spanned by the series appears
/// (months without bars get `0.0`), each value being `Π(1+r) - 1` over that
/// month's bars in input order. `NaN` bars contribute nothing (pandas
/// `prod` skips them).
pub fn monthly_returns(returns: &[f64], ts: &[Timestamp]) -> BTreeMap<String, f64> {
    let mut by_month: BTreeMap<(i32, u32), Vec<f64>> = BTreeMap::new();
    for (r, t) in returns.iter().zip(ts.iter()) {
        by_month.entry((t.year(), t.month())).or_default().push(*r);
    }
    let mut out = BTreeMap::new();
    if let (Some((y0, m0)), Some((y1, m1))) = (by_month.keys().next(), by_month.keys().next_back())
    {
        let (mut y, mut m) = (*y0, *m0);
        loop {
            let value = match by_month.get(&(y, m)) {
                Some(xs) => {
                    let factors: Vec<f64> = xs.iter().map(|r| 1.0 + r).collect();
                    math::prod(&factors) - 1.0
                }
                None => 0.0,
            };
            out.insert(format!("{y:04}-{m:02}"), value);
            if (y, m) == (*y1, *m1) {
                break;
            }
            m += 1;
            if m == 13 {
                m = 1;
                y += 1;
            }
        }
    }
    out
}

/// Per-calendar-day sums over the days that have observations (pandas
/// `resample("D").sum()`; empty days contribute 0 and cannot change either
/// the grand total or the set of negative days, which is all
/// `gain_to_pain_ratio` consumes). `NaN` bars are skipped.
pub fn daily_sums(ts: &[Timestamp], values: &[f64]) -> Vec<f64> {
    let mut by_day: BTreeMap<i64, f64> = BTreeMap::new();
    for (v, t) in values.iter().zip(ts.iter()) {
        if v.is_nan() {
            continue;
        }
        *by_day.entry(t.day_number()).or_insert(0.0) += v;
    }
    by_day.into_values().collect()
}

/// Rolling mean, pandas `Series.rolling(window).mean()` semantics: right-
/// aligned windows, `min_periods = window` (`None` until the window is
/// full), `NaN` anywhere in the window → `None`.
pub fn rolling_mean(xs: &[f64], window: usize) -> Vec<Option<f64>> {
    rolling_reduce(xs, window, |w| {
        let mut acc = 0.0;
        for x in w {
            acc += x;
        }
        Some(acc / w.len() as f64)
    })
}

/// Rolling standard deviation (ddof=1), same window/`NaN` semantics as
/// [`rolling_mean`].
pub fn rolling_std(xs: &[f64], window: usize) -> Vec<Option<f64>> {
    rolling_reduce(xs, window, |w| {
        let n = w.len() as f64;
        let m = w.iter().sum::<f64>() / n;
        let s2 = w.iter().map(|x| (x - m) * (x - m)).sum::<f64>();
        Some((s2 / (n - 1.0)).sqrt())
    })
}

fn rolling_reduce(
    xs: &[f64],
    window: usize,
    f: impl Fn(&[f64]) -> Option<f64>,
) -> Vec<Option<f64>> {
    let n = xs.len();
    (0..n)
        .map(|i| {
            if i + 1 < window {
                return None;
            }
            let slice = &xs[i + 1 - window..=i];
            if slice.iter().any(|x| x.is_nan()) {
                return None;
            }
            f(slice)
        })
        .collect()
}

/// Rolling Sharpe series (quantstats `rolling_sharpe`): rf is de-annualized
/// over `periods_per_year` and subtracted from every bar, then
/// `rolling_mean / rolling_std` (ddof=1), annualized by
/// `sqrt(periods_per_year)`. Entries are `None` where the window is not full
/// or holds a `NaN`.
pub fn rolling_sharpe(
    xs: &[f64],
    window: usize,
    periods_per_year: f64,
    rf: f64,
) -> Vec<Option<f64>> {
    let excess: Vec<f64> = if rf == 0.0 {
        xs.to_vec()
    } else if periods_per_year > 0.0 && 1.0 + rf > 0.0 {
        let per = (1.0 + rf).powf(1.0 / periods_per_year) - 1.0;
        xs.iter().map(|x| x - per).collect()
    } else {
        return vec![None; xs.len()];
    };
    let means = rolling_mean(&excess, window);
    let stds = rolling_std(&excess, window);
    let ann = periods_per_year.sqrt();
    means
        .iter()
        .zip(stds.iter())
        .map(|(m, s)| match (m, s) {
            (Some(mv), Some(sv)) => Some(mv / sv * ann),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts_list(specs: &[&str]) -> Vec<Timestamp> {
        specs.iter().map(|s| Timestamp::parse(s).unwrap()).collect()
    }

    #[test]
    fn parses_both_csv_timestamp_shapes() {
        let d = Timestamp::parse("2024-01-02").unwrap();
        assert_eq!(d.date_iso(), "2024-01-02");
        assert_eq!(d.seconds_of_day(), 0);
        let t = Timestamp::parse("2024-06-01 00:05:00").unwrap();
        assert_eq!(t.date_iso(), "2024-06-01");
        assert_eq!(t.seconds_of_day(), 300);
        let t2 = Timestamp::parse("2024-06-01T00:05:00.123").unwrap();
        assert_eq!(t2.seconds_of_day(), 300);
        assert!(Timestamp::parse("not-a-date").is_err());
        assert!(Timestamp::parse("2024-13-01").is_err());
    }

    #[test]
    fn day_number_leap_aware() {
        let feb = Timestamp::parse("2024-02-01").unwrap();
        let mar = Timestamp::parse("2024-03-01").unwrap();
        assert_eq!(mar.day_number() - feb.day_number(), 29); // 2024 leap
        let feb23 = Timestamp::parse("2023-02-01").unwrap();
        let mar23 = Timestamp::parse("2023-03-01").unwrap();
        assert_eq!(mar23.day_number() - feb23.day_number(), 28);
    }

    #[test]
    fn equity_and_drawdown_hand_computed() {
        // [0.1, -0.2, 0.05] → equity [1.1, 0.88, 0.924].
        let eq = equity(&[0.1, -0.2, 0.05]);
        assert!((eq[0] - 1.1).abs() < 1e-15);
        assert!((eq[1] - 0.88).abs() < 1e-15);
        assert!((eq[2] - 0.924).abs() < 1e-15);
        // dd vs phantom peak 1.0: [0, -0.2, 0.924/1.1-1].
        let dd = drawdown(&[0.1, -0.2, 0.05]);
        assert_eq!(dd[0], 0.0);
        assert!((dd[1] + 0.2).abs() < 1e-15);
        assert!((dd[2] + 0.16).abs() < 1e-15);
        assert!((max_drawdown(&[0.1, -0.2, 0.05]) + 0.2).abs() < 1e-15);
        // First-bar loss counts against the phantom baseline.
        assert!((max_drawdown(&[-0.1, 0.0]) + 0.1).abs() < 1e-15);
        // Never-declining series and empty input give 0.0.
        assert_eq!(max_drawdown(&[0.1, 0.2]), 0.0);
        assert_eq!(max_drawdown(&[]), 0.0);
    }

    #[test]
    fn drawdown_details_hand_computed() {
        // dd = [0, -0.2, -0.16] on consecutive days → one episode.
        let ts = ts_list(&["2024-01-01", "2024-01-02", "2024-01-03"]);
        let details = drawdown_details(&ts, &[0.0, -0.2, -0.16]);
        assert_eq!(details.len(), 1);
        let d = &details[0];
        assert_eq!(d.start, "2024-01-02");
        assert_eq!(d.valley, "2024-01-02");
        assert_eq!(d.end, "2024-01-03");
        assert_eq!(d.days, 2.0);
        assert!((d.max_drawdown + 20.0).abs() < 1e-12);
        // 99% cutoff: -dd = [0.2, 0.16], q99 = 0.1996 → keep [0.16] → -16%.
        assert!((d.max_drawdown_99 + 16.0).abs() < 1e-12);
    }

    #[test]
    fn drawdown_details_begins_and_ends_mid_drawdown() {
        // Begins mid-drawdown (no zero before the first non-zero bar) with a
        // later recovery: quantstats inserts a row anchored at bar 0.
        let ts = ts_list(&[
            "2024-01-01",
            "2024-01-02",
            "2024-01-03",
            "2024-01-04",
            "2024-01-05",
        ]);
        let d = drawdown_details(&ts, &[-0.1, -0.05, 0.0, -0.02, 0.0]);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].start, "2024-01-01");
        assert_eq!(d[0].end, "2024-01-02");
        assert_eq!(d[1].start, "2024-01-04");
        assert_eq!(d[1].end, "2024-01-04");
        // Begins mid-drawdown and never recovers → no rows (quantstats
        // early-return; pinned quirk).
        assert!(drawdown_details(&ts[..3], &[-0.1, -0.05, -0.03]).is_empty());
    }

    #[test]
    fn monthly_pivot_compounds_and_fills_gaps() {
        let ts = ts_list(&[
            "2024-01-15",
            "2024-01-20",
            "2024-03-01", // February empty
        ]);
        let m = monthly_returns(&[0.1, -0.05, 0.2], &ts);
        assert_eq!(m.len(), 3);
        let jan = 1.1 * 0.95 - 1.0;
        assert!((m["2024-01"] - jan).abs() < 1e-15);
        assert_eq!(m["2024-02"], 0.0); // gap month, resample('ME') fills 0.0
        assert!((m["2024-03"] - 0.2).abs() < 1e-15);
    }

    #[test]
    fn daily_sums_groups_by_calendar_day() {
        let ts = ts_list(&[
            "2024-06-01 00:00:00",
            "2024-06-01 00:05:00",
            "2024-06-02 00:00:00",
        ]);
        let sums = daily_sums(&ts, &[0.001, 0.002, -0.004]);
        assert_eq!(sums.len(), 2);
        assert!((sums[0] - 0.003).abs() < 1e-15);
        assert!((sums[1] + 0.004).abs() < 1e-15);
    }

    #[test]
    fn rolling_windows_align_like_pandas() {
        let xs = [1.0, 2.0, 3.0, 4.0, 5.0];
        let stds = rolling_std(&xs, 3);
        assert_eq!(stds[0], None);
        assert_eq!(stds[1], None);
        // std([1,2,3], ddof=1) = 1.
        assert!((stds[2].unwrap() - 1.0).abs() < 1e-15);
        assert!((stds[4].unwrap() - 1.0).abs() < 1e-15);
        // NaN inside a window poisons it.
        let xs = [1.0, f64::NAN, 3.0];
        assert_eq!(rolling_std(&xs, 2)[2], None);
    }

    #[test]
    fn rolling_sharpe_zero_window_guard() {
        let out = rolling_sharpe(&[0.01, -0.02, 0.03], 5, 252.0, 0.0);
        assert!(out.iter().all(Option::is_none));
    }
}
