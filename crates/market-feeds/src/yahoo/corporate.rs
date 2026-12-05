// SPDX-License-Identifier: MIT
//! Corporate-action checks of Yahoo's split-adjusted prices.
//!
//! Yahoo's prices are adjusted for the splits and bonus issues it lists, but
//! not always fully:
//!
//! * A source may not have caught up yet, so prices show the whole split as
//!   a gap on its date. The listed ratio is taken when the gap matches it.
//! * Yahoo lists a split plus a bonus on one day as the split alone while
//!   adjusting the prices (or intraday bars) by a different amount. A gap on
//!   the date that is a clean ratio (a whole number or a half from two up,
//!   within 3%) is taken instead.
//! * Yahoo sometimes adjusts only back to 1 January of the split's year, so
//!   prices drop by the ratio on an ordinary day and show no gap on the
//!   split date (TRENT's 3:2 bonus of 4 June 2026 from 1 January 2026;
//!   CONCOR from 1 January 2025; GPIL and MOTILALOFS from 1 January 2024).
//!   When the date shows no gap, the year before it is searched for an
//!   overnight gap within 3% of a ratio of at least 1.25 and the bars
//!   before that seam are divided.
//!
//! Real moves and Yahoo's one-day bad prints stay as they are: an ordinary
//! or untidy move on the date is left alone, only gaps before the date are
//! searched, and a window that also jumps back by the ratio (a bad print at
//! twice or half the price) is not a seam. When such a jump back sits beside
//! a seam candidate the evidence is ambiguous: nothing is changed and the
//! range is reported as an anomaly, with the data and its source kept. A
//! large gap on the date that is neither the listed nor a clean ratio is
//! reported the same way. Prices are divided by the factor and volumes
//! multiplied by it, so the adjustment is never applied twice: corrected
//! prices show no gap and produce no further correction.

use jiff::{Span, civil::Date};
use joseph_contracts::Candle;
use rust_decimal::{Decimal, prelude::ToPrimitive};

/// Smallest listed ratio taken from a gap on the date (smaller ratios look
/// like an ordinary day's move).
const LISTED_MIN: f64 = 1.2;
/// Smallest ratio searched for as a partial-adjustment seam.
const SEAM_MIN: f64 = 1.25;
/// Smallest gap read as a clean ratio.
const CLEAN_MIN: f64 = 1.9;
/// Tolerance of a seam and a clean ratio (3%).
const NEAR: f64 = 1.03;
/// Days after the split date in which its first bar may fall.
const DATE_SLACK_DAYS: i64 = 7;
/// Days before the split date searched for a seam.
const SEAM_DAYS: i64 = 366;
/// Price decimals kept after division.
const ADJUSTED_DP: u32 = 8;

/// Why a correction was made.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Evidence {
    /// The gap on the split date matches the listed ratio.
    ListedRatio,
    /// The gap on the split date is a clean ratio other than the listed one.
    CleanGap,
    /// Yahoo adjusted only part of the way back; the seam is the gap found.
    PartialSeam,
}

/// A correction of prices Yahoo has not (fully) adjusted.
#[derive(Clone, Debug, PartialEq)]
pub struct Correction {
    /// Exchange date of the listed split or bonus issue.
    pub split_day: Date,
    /// Start of the first bar left as it is, UTC epoch milliseconds; prices
    /// of earlier bars are divided by `factor`.
    pub from_ms: u64,
    /// Price divisor and volume multiplier of the earlier bars.
    pub factor: Decimal,
    /// Evidence that confirmed it.
    pub evidence: Evidence,
}

/// A range whose corporate-action basis could not be confirmed.
#[derive(Clone, Debug, PartialEq)]
pub struct Anomaly {
    /// Exchange date of the listed split or bonus issue concerned.
    pub split_day: Date,
    /// Start of the first bar of the range, UTC epoch milliseconds.
    pub from_ms: u64,
    /// End of the last bar of the range, UTC epoch milliseconds.
    pub to_ms: u64,
    /// What was found.
    pub reason: &'static str,
}

/// Corrections applied to one series and the anomalies left unresolved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CorporateReport {
    /// Corrections in split-date order.
    pub corrections: Vec<Correction>,
    /// Ranges reported without a change.
    pub anomalies: Vec<Anomaly>,
}

/// One bar's place and prices for the checks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Point {
    /// Bar start in UTC epoch milliseconds.
    pub start_ms: u64,
    /// Bar end in UTC epoch milliseconds.
    pub end_ms: u64,
    /// Exchange-local session date.
    pub day: Date,
    /// Opening price.
    pub open: f64,
    /// Closing price.
    pub close: f64,
}

impl Point {
    /// Returns the check values of `candle` on session date `day`.
    pub(crate) fn of(candle: &Candle, day: Date) -> Self {
        Self {
            start_ms: candle.start_ms,
            end_ms: candle.end_ms,
            day,
            open: candle.open.to_f64().unwrap_or(f64::NAN),
            close: candle.close.to_f64().unwrap_or(f64::NAN),
        }
    }
}

/// A listed split or bonus issue on its exchange date.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Listed {
    /// Exchange date.
    pub day: Date,
    /// New shares per old share.
    pub ratio: Decimal,
}

/// Seam search result.
enum Seam {
    /// No candidate.
    None,
    /// The bar index of the seam.
    Found(usize),
    /// Candidate seam beside a jump back by the ratio: bar indexes of both.
    Ambiguous(usize, usize),
}

/// Returns `day` shifted by `days`, saturating at the calendar's bounds.
fn shift(day: Date, days: i64) -> Date {
    day.checked_add(Span::new().days(days)).unwrap_or(day)
}

/// Returns the overnight gap `ln(close before / open after)`, or None when
/// either price is not positive.
fn gap(before: &Point, after: &Point) -> Option<f64> {
    (before.close > 0.0 && after.open > 0.0).then(|| (before.close / after.open).ln())
}

/// Returns the split or bonus factor that a `gap` (log of before over
/// after) is within 3%: a whole number or a half from two up, inverted for
/// a reverse split. Nothing under 1.9 times, which a day's move could be.
fn clean_ratio(gap: f64) -> Option<Decimal> {
    if !gap.is_finite() || gap.abs() < CLEAN_MIN.ln() {
        return None;
    }
    let size = gap.abs().exp();
    let halves = (size * 2.0).round();
    let ratio = halves / 2.0;
    if ratio < 2.0 || (ratio.ln() - size.ln()).abs() >= NEAR.ln() {
        return None;
    }
    let ratio = Decimal::from_f64_retain(halves)? / Decimal::TWO;
    if gap > 0.0 {
        Some(ratio)
    } else {
        Decimal::ONE.checked_div(ratio)
    }
}

/// Searches the year before the split on `date` (bar index `k` is its first
/// bar) for the seam where Yahoo stopped adjusting by `want` (the log
/// ratio): the bar opening that far off its previous close, within 3%, the
/// closest winning. Gaps from a week before that year to a week after the
/// date are examined for a jump back by the ratio, which marks a bad print.
fn seam(points: &[Point], k: usize, date: Date, want: f64) -> Seam {
    if !want.is_finite() || want.abs() < SEAM_MIN.ln() {
        return Seam::None;
    }
    let from = shift(date, -SEAM_DAYS);
    let early = shift(from, -DATE_SLACK_DAYS);
    let late = shift(date, DATE_SLACK_DAYS);
    let end = points.partition_point(|point| point.day <= late);
    let gaps: Vec<(usize, f64)> = (1..end)
        .rev()
        .take_while(|&index| points[index].day >= early)
        .filter_map(|index| Some((index, gap(&points[index - 1], &points[index])?)))
        .collect();
    let candidate = gaps
        .iter()
        .filter(|&&(index, value)| {
            index < k && points[index].day >= from && (value - want).abs() < NEAR.ln()
        })
        .min_by(|left, right| (left.1 - want).abs().total_cmp(&(right.1 - want).abs()))
        .map(|&(index, _)| index);
    let back = gaps
        .iter()
        .find(|&&(_, value)| (value + want).abs() < 0.1 * want.abs())
        .map(|&(index, _)| index);
    match (candidate, back) {
        (Some(index), None) => Seam::Found(index),
        (Some(index), Some(back)) => Seam::Ambiguous(index, back),
        _ => Seam::None,
    }
}

/// Checks `points` (one series in time order) against the listed `splits`
/// and returns the corrections to apply and the anomalies to report.
pub(crate) fn plan(points: &[Point], splits: &[Listed]) -> CorporateReport {
    let mut report = CorporateReport::default();
    for split in splits {
        let Some(ratio) = split
            .ratio
            .to_f64()
            .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
        else {
            continue;
        };
        let want = ratio.ln();
        let k = points.partition_point(|point| point.day < split.day);
        if k == 0 {
            continue;
        }
        let mut found = None;
        if k < points.len()
            && points[k].day <= shift(split.day, DATE_SLACK_DAYS)
            && let Some(value) = gap(&points[k - 1], &points[k])
        {
            let listed = want.abs() >= LISTED_MIN.ln() && (value - want).abs() < 0.4 * want.abs();
            found = if listed {
                Some((k, split.ratio, Evidence::ListedRatio))
            } else {
                clean_ratio(value).map(|factor| (k, factor, Evidence::CleanGap))
            };
            if found.is_none() && value.abs() >= CLEAN_MIN.ln() {
                report.anomalies.push(Anomaly {
                    split_day: split.day,
                    from_ms: points[k - 1].start_ms,
                    to_ms: points[k].end_ms,
                    reason: "gap on the split date is neither the listed nor a clean ratio",
                });
            }
        }
        if found.is_none() {
            match seam(points, k, split.day, want) {
                Seam::Found(index) => found = Some((index, split.ratio, Evidence::PartialSeam)),
                Seam::Ambiguous(index, back) => report.anomalies.push(Anomaly {
                    split_day: split.day,
                    from_ms: points[index.min(back) - 1].start_ms,
                    to_ms: points[index.max(back)].end_ms,
                    reason: "ratio-sized seam beside a jump back (a bad print); left unadjusted",
                }),
                Seam::None => {}
            }
        }
        if let Some((index, factor, evidence)) = found {
            report.corrections.push(Correction {
                split_day: split.day,
                from_ms: points[index].start_ms,
                factor,
                evidence,
            });
        }
    }
    report
}

impl CorporateReport {
    /// Returns the price divisor of a bar starting at `start_ms`: the
    /// product of the factors of corrections whose seam is after it.
    pub fn factor_before(&self, start_ms: u64) -> Decimal {
        self.corrections
            .iter()
            .filter(|correction| start_ms < correction.from_ms)
            .fold(Decimal::ONE, |factor, correction| {
                factor * correction.factor
            })
    }

    /// Divides the prices and multiplies the volumes of `candles` by their
    /// factors. Returns whether any candle changed.
    pub(crate) fn apply(&self, candles: &mut [Candle]) -> bool {
        let mut changed = false;
        for candle in candles {
            let factor = self.factor_before(candle.start_ms);
            if factor == Decimal::ONE || factor <= Decimal::ZERO {
                continue;
            }
            let price = |value: Decimal| {
                value
                    .checked_div(factor)
                    .map_or(value, |value| value.round_dp(ADJUSTED_DP).normalize())
            };
            candle.open = price(candle.open);
            candle.high = price(candle.high);
            candle.low = price(candle.low);
            candle.close = price(candle.close);
            candle.base_volume = (candle.base_volume * factor)
                .round_dp(ADJUSTED_DP)
                .normalize();
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One day in milliseconds.
    const DAY_MS: u64 = 86_400_000;

    /// Builds daily points from `(open, close)` pairs starting 2024-01-01.
    fn days(prices: &[(f64, f64)]) -> Vec<Point> {
        let first: Date = "2024-01-01".parse().unwrap();
        prices
            .iter()
            .enumerate()
            .map(|(index, &(open, close))| Point {
                start_ms: index as u64 * DAY_MS,
                end_ms: (index as u64 + 1) * DAY_MS,
                day: shift(first, index as i64),
                open,
                close,
            })
            .collect()
    }

    /// Builds flat points with open equal to close.
    fn flat(closes: &[f64]) -> Vec<Point> {
        days(
            &closes
                .iter()
                .map(|&close| (close, close))
                .collect::<Vec<_>>(),
        )
    }

    /// Lists a split of `ratio` on the date of bar `index`.
    fn split(index: i64, ratio: &str) -> Listed {
        Listed {
            day: shift("2024-01-01".parse().unwrap(), index),
            ratio: ratio.parse().unwrap(),
        }
    }

    /// Applies the plan of `points` to their closes.
    fn closes(points: &[Point], report: &CorporateReport) -> Vec<f64> {
        points
            .iter()
            .map(|point| point.close / report.factor_before(point.start_ms).to_f64().unwrap())
            .collect()
    }

    /// Adjusts raw prices by the listed ratio and leaves adjusted ones alone.
    #[test]
    fn adjusts_missing_splits_and_leaves_adjusted_ones() {
        let raw = flat(&[200.0, 202.0, 101.0, 100.0]);
        let report = plan(&raw, &[split(2, "2")]);
        assert_eq!(report.corrections.len(), 1);
        assert_eq!(report.corrections[0].evidence, Evidence::ListedRatio);
        assert_eq!(closes(&raw, &report), [100.0, 101.0, 101.0, 100.0]);
        let adjusted = flat(&[100.0, 101.0, 101.0, 100.0]);
        assert_eq!(
            plan(&adjusted, &[split(2, "2")]),
            CorporateReport::default()
        );
        // A split plus a bonus listed as the split alone (2:1 for x5).
        let both = flat(&[4665.5, 931.5]);
        let report = plan(&both, &[split(1, "2")]);
        assert_eq!(report.corrections[0].evidence, Evidence::CleanGap);
        assert_eq!(report.corrections[0].factor, Decimal::from(5));
        // An ordinary or untidy move on the date stays, the untidy one reported.
        assert_eq!(
            plan(&flat(&[100.0, 97.0]), &[split(1, "2")]),
            CorporateReport::default()
        );
        let untidy = plan(&flat(&[100.0, 30.0]), &[split(1, "2")]);
        assert!(untidy.corrections.is_empty());
        assert_eq!(untidy.anomalies.len(), 1);
        // A 1-for-5 reverse split.
        let reverse = flat(&[2.0, 2.1, 10.4]);
        let report = plan(&reverse, &[split(2, "0.2")]);
        assert!((closes(&reverse, &report)[0] - 10.0).abs() < 1e-9);
    }

    /// Finishes the year-start seam of a partially adjusted bonus (TRENT,
    /// 3:2 on 4 June 2026, adjusted from 1 January 2026 only) once.
    #[test]
    fn finishes_a_partial_year_start_adjustment() {
        let yahoo = days(&[
            (4225.0, 4279.0),
            (2852.667, 2864.933),
            (2866.667, 2939.733),
            (2950.0, 2960.0),
            (2961.0, 2970.0),
            (2972.0, 2980.0),
        ]);
        let report = plan(&yahoo, &[split(4, "1.5")]);
        assert_eq!(report.corrections.len(), 1);
        let correction = &report.corrections[0];
        assert_eq!(correction.evidence, Evidence::PartialSeam);
        assert_eq!(correction.from_ms, DAY_MS);
        let fixed = closes(&yahoo, &report);
        assert!((fixed[0] - 4279.0 / 1.5).abs() < 1e-9);
        assert_eq!(fixed[1], 2864.933);
        // Once corrected there is nothing left to do.
        let corrected: Vec<Point> = yahoo
            .iter()
            .map(|point| {
                let factor = report.factor_before(point.start_ms).to_f64().unwrap();
                Point {
                    open: point.open / factor,
                    close: point.close / factor,
                    ..*point
                }
            })
            .collect();
        assert_eq!(
            plan(&corrected, &[split(4, "1.5")]),
            CorporateReport::default()
        );
    }

    /// The CONCOR, GPIL and MOTILALOFS shapes: seams at a year start with
    /// 5:4, 2:1 and 4:1 style ratios, found within the year before the date.
    #[test]
    fn finds_year_start_seams_of_other_ratios() {
        for (ratio, before) in [("1.25", 1250.0), ("2", 2000.0), ("4", 4000.0)] {
            let mut prices = vec![(before, before), (1000.0, 1001.0)];
            prices.extend((0..150).map(|_| (1001.0, 1001.0)));
            let points = days(&prices);
            let report = plan(&points, &[split(120, ratio)]);
            assert_eq!(report.corrections.len(), 1, "{ratio}");
            assert_eq!(report.corrections[0].from_ms, DAY_MS, "{ratio}");
            assert!(
                (closes(&points, &report)[0] - 1000.0).abs() < 1e-6,
                "{ratio}"
            );
        }
    }

    /// Correct prices, real crashes, small ratios and old gaps stay.
    #[test]
    fn never_changes_correct_prices() {
        let calm = days(&[
            (100.0, 100.0),
            (99.0, 101.0),
            (101.0, 100.0),
            (100.0, 102.0),
        ]);
        assert_eq!(plan(&calm, &[split(3, "1.5")]), CorporateReport::default());
        let crash = days(&[(100.0, 100.0), (60.0, 61.0), (61.0, 62.0), (62.0, 62.0)]);
        assert_eq!(plan(&crash, &[split(3, "1.5")]), CorporateReport::default());
        let small = days(&[(120.0, 120.0), (100.0, 100.0), (100.0, 100.0)]);
        assert_eq!(plan(&small, &[split(2, "1.2")]), CorporateReport::default());
        // A real crash after the date is never searched.
        let after = flat(&[100.0, 101.0, 102.0, 68.0, 68.0]);
        assert_eq!(plan(&after, &[split(2, "1.5")]), CorporateReport::default());
        // A demerger-sized fall (x1.65) is not the ratio.
        let demerger = flat(&[165.0, 100.0, 100.0, 101.0]);
        assert_eq!(
            plan(&demerger, &[split(3, "1.5")]),
            CorporateReport::default()
        );
        // Raw prices with the gap on the date: the earlier fall stays a fall.
        let raw = flat(&[150.0, 100.0, 100.0, 66.6667, 66.0]);
        let report = plan(&raw, &[split(3, "1.5")]);
        assert_eq!(report.corrections.len(), 1);
        assert_eq!(report.corrections[0].evidence, Evidence::ListedRatio);
        assert_eq!(report.corrections[0].from_ms, 3 * DAY_MS);
        // A ratio-sized gap more than a year before the date is too old.
        let mut old = flat(&[150.0, 100.0]);
        old.extend(flat(&[100.0; 3]).into_iter().map(|point| Point {
            start_ms: point.start_ms + 500 * DAY_MS,
            end_ms: point.end_ms + 500 * DAY_MS,
            day: shift(point.day, 500),
            ..point
        }));
        assert_eq!(plan(&old, &[split(501, "1.5")]), CorporateReport::default());
    }

    /// One-day bad prints at twice or half the price (M&M and TCS in 2005,
    /// VEDL in 2004, L&T the day before its split) are left alone and the
    /// ambiguous range is reported.
    #[test]
    fn leaves_bad_prints_and_reports_them() {
        for prices in [
            vec![81.8, 81.8, 164.7, 81.8, 85.2, 85.8],
            vec![18.2, 18.2, 9.1, 18.2, 17.3, 17.6],
        ] {
            let points = flat(&prices);
            let report = plan(&points, &[split(5, "2")]);
            assert!(report.corrections.is_empty(), "{prices:?}");
            assert_eq!(report.anomalies.len(), 1, "{prices:?}");
            assert!(report.anomalies[0].from_ms <= 2 * DAY_MS);
        }
        let eve = flat(&[295.4, 290.1, 291.0, 143.9, 299.3, 282.8]);
        assert!(plan(&eve, &[split(4, "2")]).corrections.is_empty());
    }

    /// Applies factors to candles: prices divided, volumes multiplied.
    #[test]
    fn applies_factors_to_candles() {
        let instrument: joseph_contracts::Instrument = "nse:stock:EXAMPLE".parse().unwrap();
        let candle = |start_ms: u64, close: i64| Candle {
            instrument_id: instrument.clone(),
            timeframe: joseph_contracts::Timeframe::Day,
            start_ms,
            end_ms: start_ms + DAY_MS,
            open: close.into(),
            high: close.into(),
            low: close.into(),
            close: close.into(),
            base_volume: 100.into(),
            quote_turnover: None,
            trade_count: None,
            taker_buy_base_volume: None,
            taker_buy_method: None,
            is_final: true,
            revision: 0,
            source: super::super::SOURCE,
            feed_state: joseph_contracts::FeedState::Delayed,
            received_at_ms: 0,
            event_ts_ms: None,
        };
        let report = CorporateReport {
            corrections: vec![Correction {
                split_day: "2024-01-03".parse().unwrap(),
                from_ms: DAY_MS,
                factor: Decimal::new(15, 1),
                evidence: Evidence::PartialSeam,
            }],
            anomalies: Vec::new(),
        };
        let mut candles = vec![candle(0, 4279), candle(DAY_MS, 2865)];
        assert!(report.apply(&mut candles));
        assert_eq!(candles[0].close, Decimal::new(285_266_666_667, 8));
        assert_eq!(candles[0].base_volume, Decimal::from(150));
        assert_eq!(candles[1].close, Decimal::from(2865));
    }
}
