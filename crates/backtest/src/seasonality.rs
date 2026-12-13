// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The report's seasonality analytics, the Joseph extension beyond
//! TradingView: when the run made and lost its money. The monthly and
//! yearly profit and loss, and the weekday bars, are bucketed on the
//! trade's EXIT time — the moment its profit is realized — while the
//! entry grid buckets on the trade's ENTRY time, so it answers "when
//! do I open trades that win?". All buckets are UTC, like the report's
//! other calendar figures; a pure library module: no I/O, no clock, no
//! threads.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::ledger::Trade;
use crate::time::{day_of_week, hour_of_day, month_of_year, year_of};

/// One UTC month of realized profit and loss: the trades that were
/// closed in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeasonMonth {
    /// The year.
    pub year: i64,
    /// The month, 1–12.
    pub month: i64,
    /// The net profit of the month's trades.
    pub net_profit: f64,
    /// Trades closed in the month.
    pub trades: usize,
    /// Winning trades (a positive profit).
    pub winners: usize,
}

/// One UTC year of realized profit and loss.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeasonYear {
    /// The year.
    pub year: i64,
    /// The net profit of the year's trades.
    pub net_profit: f64,
    /// Trades closed in the year.
    pub trades: usize,
    /// Winning trades (a positive profit).
    pub winners: usize,
}

/// One day of week of realized profit and loss. The weekday is 0–6
/// with Sunday first, like the report's weekday buckets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeasonWeekday {
    /// The day of week, 0–6 with Sunday first.
    pub weekday: i64,
    /// The net profit of the weekday's trades.
    pub net_profit: f64,
    /// Trades closed on the weekday.
    pub trades: usize,
    /// Winning trades (a positive profit).
    pub winners: usize,
}

/// One cell of the entry grid: the trades opened in one UTC hour of one
/// day of week. The weekday is 0–6 with Sunday first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeasonEntryCell {
    /// The day of week, 0–6 with Sunday first.
    pub weekday: i64,
    /// The entry hour in UTC, 0–23.
    pub hour: i64,
    /// The net profit of the cell's trades.
    pub net_profit: f64,
    /// Trades opened in the cell.
    pub trades: usize,
    /// Winning trades (a positive profit).
    pub winners: usize,
}

/// The seasonality of a run: the realized profit and loss by month,
/// year and weekday (bucketed on the exit time), and the entry grid of
/// profit and loss by entry hour and weekday.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seasonality {
    /// Months with trades, sorted by year then month.
    pub months: Vec<SeasonMonth>,
    /// Years with trades, sorted by year.
    pub years: Vec<SeasonYear>,
    /// All seven weekdays, Sunday first, zeros included.
    pub weekdays: Vec<SeasonWeekday>,
    /// Entry cells with trades, sorted by weekday then hour.
    pub entry: Vec<SeasonEntryCell>,
}

/// Returns the (net profit, trade count, winner count) of one bucket.
fn summarize(trades: &[&Trade]) -> (f64, usize, usize) {
    (
        trades.iter().map(|t| t.pnl).sum(),
        trades.len(),
        trades.iter().filter(|t| t.pnl > 0.0).count(),
    )
}

/// Returns the seasonality of the closed `trades`, or `None` without
/// closed trades. The months, years and weekdays bucket on the exit
/// time (when the profit is realized); the entry grid buckets on the
/// entry time. All buckets are UTC.
pub fn seasonality(trades: &[Trade]) -> Option<Seasonality> {
    if trades.is_empty() {
        return None;
    }
    let mut months: BTreeMap<(i64, i64), Vec<&Trade>> = BTreeMap::new();
    let mut years: BTreeMap<i64, Vec<&Trade>> = BTreeMap::new();
    let mut weekdays: [Vec<&Trade>; 7] = Default::default();
    let mut entry: BTreeMap<(i64, i64), Vec<&Trade>> = BTreeMap::new();
    for t in trades {
        let exit = t.exit_time_ms;
        months
            .entry((year_of(exit), month_of_year(exit)))
            .or_default()
            .push(t);
        years.entry(year_of(exit)).or_default().push(t);
        let weekday = day_of_week(exit) as usize;
        weekdays[weekday].push(t);
        entry
            .entry((day_of_week(t.entry_time_ms), hour_of_day(t.entry_time_ms)))
            .or_default()
            .push(t);
    }
    let months = months
        .into_iter()
        .map(|((year, month), ts)| {
            let (net_profit, trades, winners) = summarize(&ts);
            SeasonMonth {
                year,
                month,
                net_profit,
                trades,
                winners,
            }
        })
        .collect();
    let years = years
        .into_iter()
        .map(|(year, ts)| {
            let (net_profit, trades, winners) = summarize(&ts);
            SeasonYear {
                year,
                net_profit,
                trades,
                winners,
            }
        })
        .collect();
    let weekdays = weekdays
        .into_iter()
        .enumerate()
        .map(|(weekday, ts)| {
            let (net_profit, trades, winners) = summarize(&ts);
            SeasonWeekday {
                weekday: weekday as i64,
                net_profit,
                trades,
                winners,
            }
        })
        .collect();
    let entry = entry
        .into_iter()
        .map(|((weekday, hour), ts)| {
            let (net_profit, trades, winners) = summarize(&ts);
            SeasonEntryCell {
                weekday,
                hour,
                net_profit,
                trades,
                winners,
            }
        })
        .collect();
    Some(Seasonality {
        months,
        years,
        weekdays,
        entry,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::Trade;

    /// Returns a closed trade with the given profit and times. The
    /// times are UTC epoch milliseconds chosen with `date -u`.
    fn trade(pnl: f64, entry_time_ms: i64, exit_time_ms: i64) -> Trade {
        Trade {
            entry_id: "e".into(),
            exit_id: "x".into(),
            long: pnl >= 0.0,
            qty: 1.0,
            entry_price: 100.0,
            entry_bar: 0,
            entry_time_ms,
            exit_price: 100.0,
            exit_bar: 0,
            exit_time_ms,
            pnl,
            entry_value: 100.0,
            commission: 0.0,
            entry_commission: 0.0,
            runup: 0.0,
            drawdown: 0.0,
            entry_comment: String::new(),
            exit_comment: String::new(),
        }
    }

    /// The realized profit and loss buckets on the exit time: months,
    /// years and the seven weekdays, Sunday first, zeros included.
    #[test]
    fn realized_profit_buckets_on_the_exit_time() {
        // Exits: Sat 2025-12-20 09:15, Sun 2026-01-04 08:00,
        // Mon 2026-01-05 10:00, Tue 2026-01-06 09:00,
        // Tue 2026-02-10 14:30 (UTC).
        let trades = [
            trade(20.0, 0, 1_766_222_100_000),
            trade(-5.0, 0, 1_767_513_600_000),
            trade(30.0, 0, 1_767_607_200_000),
            trade(-10.0, 0, 1_767_690_000_000),
            trade(50.0, 0, 1_770_733_800_000),
        ];
        let season = seasonality(&trades).expect("trades season");
        assert_eq!(
            season.months,
            vec![
                SeasonMonth {
                    year: 2025,
                    month: 12,
                    net_profit: 20.0,
                    trades: 1,
                    winners: 1
                },
                SeasonMonth {
                    year: 2026,
                    month: 1,
                    net_profit: 15.0,
                    trades: 3,
                    winners: 1
                },
                SeasonMonth {
                    year: 2026,
                    month: 2,
                    net_profit: 50.0,
                    trades: 1,
                    winners: 1
                },
            ]
        );
        assert_eq!(
            season.years,
            vec![
                SeasonYear {
                    year: 2025,
                    net_profit: 20.0,
                    trades: 1,
                    winners: 1
                },
                SeasonYear {
                    year: 2026,
                    net_profit: 65.0,
                    trades: 4,
                    winners: 2
                },
            ]
        );
        // Sunday first: only Sun, Mon, Tue and Sat have trades.
        assert_eq!(season.weekdays.len(), 7);
        assert_eq!(season.weekdays[0].net_profit, -5.0);
        assert_eq!(season.weekdays[0].trades, 1);
        assert_eq!(season.weekdays[0].winners, 0);
        assert_eq!(season.weekdays[1].net_profit, 30.0);
        assert_eq!(season.weekdays[2].net_profit, 40.0);
        assert_eq!(season.weekdays[2].trades, 2);
        assert_eq!(season.weekdays[2].winners, 1);
        assert_eq!(season.weekdays[6].net_profit, 20.0);
        for weekday in [3, 4, 5] {
            assert_eq!(season.weekdays[weekday].trades, 0);
            assert_eq!(season.weekdays[weekday].net_profit, 0.0);
        }
    }

    /// The entry grid buckets on the entry time: one cell per weekday
    /// and hour with trades, sorted by weekday then hour.
    #[test]
    fn entry_grid_buckets_on_the_entry_time() {
        // Entries: Sun 2026-01-04 08:00 and two on Mon
        // 2026-01-05 10:00 / 10:30 (UTC).
        let trades = [
            trade(50.0, 1_767_513_600_000, 1_767_517_200_000),
            trade(30.0, 1_767_607_200_000, 1_767_610_800_000),
            trade(-10.0, 1_767_609_000_000, 1_767_612_600_000),
        ];
        let season = seasonality(&trades).expect("trades season");
        assert_eq!(
            season.entry,
            vec![
                SeasonEntryCell {
                    weekday: 0,
                    hour: 8,
                    net_profit: 50.0,
                    trades: 1,
                    winners: 1
                },
                SeasonEntryCell {
                    weekday: 1,
                    hour: 10,
                    net_profit: 20.0,
                    trades: 2,
                    winners: 1
                },
            ]
        );
    }

    /// A run without closed trades has no seasonality.
    #[test]
    fn no_trades_have_no_seasonality() {
        assert!(seasonality(&[]).is_none());
    }
}
