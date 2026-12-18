// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Entry/exit tag statistics: every trade of every instrument is counted
//! once per grouping — by its `exit_reason` string and by its direction
//! (`"long"`/`"short"`) — giving per-tag trade counts, win/loss splits,
//! total and average P&L and win rate.

use std::collections::BTreeMap;

use crate::request::{Direction, MultiRequest};

/// Per-tag trade statistics for one grouping.
#[derive(Clone, Debug)]
pub struct TagStat {
    /// The tag: an `exit_reason` string, or `"long"`/`"short"`.
    pub tag: String,
    /// Number of trades carrying the tag (always >= 1 for an emitted group).
    pub count: usize,
    /// Trades with strictly positive P&L.
    pub wins: usize,
    /// Trades with strictly negative P&L.
    pub losses: usize,
    /// Sum of the tagged trades' P&L, in account currency.
    pub total_pnl: f64,
    /// `total_pnl / count`.
    pub avg_pnl: f64,
    /// `wins / count`.
    pub win_rate: f64,
}

/// The full tag report: trades grouped by exit reason and by direction.
#[derive(Clone, Debug)]
pub struct TagReport {
    /// Per-`exit_reason` statistics, sorted by tag.
    pub by_exit_reason: Vec<TagStat>,
    /// Per-direction statistics (`"long"`/`"short"`), sorted by tag.
    pub by_direction: Vec<TagStat>,
}

/// Computes the entry/exit tag statistics over every trade of every
/// instrument.
///
/// A trade counts as a win when its P&L is strictly positive and as a loss
/// when strictly negative (breakeven trades count towards `count` but are
/// neither), matching the per-symbol table's convention. Both groupings
/// cover the same trade set, so their count and `total_pnl` sums agree with
/// each other and with the raw trade list. A run without trades yields two
/// empty `Vec`s.
pub fn tag_stats(req: &MultiRequest) -> TagReport {
    let mut by_reason: BTreeMap<&str, TagAcc> = BTreeMap::new();
    let mut by_direction: BTreeMap<&str, TagAcc> = BTreeMap::new();
    for instrument in &req.instruments {
        for trade in &instrument.trades {
            let pnl = trade.pnl;
            by_reason
                .entry(trade.exit_reason.as_str())
                .or_default()
                .add(pnl);
            by_direction
                .entry(direction_tag(trade.direction))
                .or_default()
                .add(pnl);
        }
    }
    TagReport {
        by_exit_reason: finish(by_reason),
        by_direction: finish(by_direction),
    }
}

/// `"long"`/`"short"` label of a trade direction.
fn direction_tag(direction: Direction) -> &'static str {
    match direction {
        Direction::Long => "long",
        Direction::Short => "short",
    }
}

/// Running per-tag totals.
#[derive(Default)]
struct TagAcc {
    count: usize,
    wins: usize,
    losses: usize,
    total_pnl: f64,
}

impl TagAcc {
    /// Records one trade's P&L.
    fn add(&mut self, pnl: f64) {
        self.count += 1;
        if pnl > 0.0 {
            self.wins += 1;
        } else if pnl < 0.0 {
            self.losses += 1;
        }
        self.total_pnl += pnl;
    }

    /// Finalises the accumulator into a [`TagStat`]; `count` is >= 1 by
    /// construction, so both ratios are always defined.
    fn finish(self, tag: String) -> TagStat {
        TagStat {
            tag,
            count: self.count,
            wins: self.wins,
            losses: self.losses,
            total_pnl: self.total_pnl,
            avg_pnl: self.total_pnl / self.count as f64,
            win_rate: self.wins as f64 / self.count as f64,
        }
    }
}

/// Turns the sorted tag accumulators into stats, sorted by tag.
fn finish(groups: BTreeMap<&str, TagAcc>) -> Vec<TagStat> {
    groups
        .into_iter()
        .map(|(tag, acc)| acc.finish(tag.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{InstrumentRun, TradeRecord};

    fn trade(direction: Direction, pnl: f64, reason: &str) -> TradeRecord {
        TradeRecord {
            entry_time_ms: 0,
            exit_time_ms: Some(1),
            direction,
            quantity: 1.0,
            entry_price: 100.0,
            exit_price: Some(100.0 + pnl),
            pnl,
            exit_reason: reason.to_string(),
            open: false,
        }
    }

    fn req(trades_per_inst: Vec<Vec<TradeRecord>>) -> MultiRequest {
        MultiRequest {
            from_ms: 0,
            to_ms: 1,
            periods_per_year: 252.0,
            rf: 0.0,
            account_currency: "USD".to_string(),
            instruments: trades_per_inst
                .into_iter()
                .enumerate()
                .map(|(i, trades)| InstrumentRun {
                    instrument_id: format!("inst{i}"),
                    venue: "binance".to_string(),
                    asset_class: "CRYPTO".to_string(),
                    market_type: "spot".to_string(),
                    initial_equity: 1000.0,
                    equity_curve: vec![(0, 1000.0)],
                    trades,
                })
                .collect(),
        }
    }

    #[test]
    fn tag_stats_groups_by_exit_reason() {
        let request = req(vec![vec![
            trade(Direction::Long, 100.0, "signal"),
            trade(Direction::Short, -50.0, "signal"),
            trade(Direction::Long, 25.0, "margin_call"),
            trade(Direction::Short, 0.0, "signal"),
        ]]);
        let report = tag_stats(&request);
        assert_eq!(report.by_exit_reason.len(), 2);
        let margin = &report.by_exit_reason[0];
        assert_eq!(margin.tag, "margin_call");
        assert_eq!(margin.count, 1);
        assert_eq!(margin.wins, 1);
        assert_eq!(margin.losses, 0);
        assert_eq!(margin.total_pnl, 25.0);
        assert_eq!(margin.avg_pnl, 25.0);
        assert_eq!(margin.win_rate, 1.0);
        let signal = &report.by_exit_reason[1];
        assert_eq!(signal.tag, "signal");
        assert_eq!(signal.count, 3);
        assert_eq!(signal.wins, 1);
        assert_eq!(signal.losses, 1);
        assert_eq!(signal.total_pnl, 50.0);
        assert!((signal.avg_pnl - 50.0 / 3.0).abs() < 1e-12);
        assert!((signal.win_rate - 1.0 / 3.0).abs() < 1e-12);
    }

    #[test]
    fn tag_stats_groups_by_direction() {
        let request = req(vec![vec![
            trade(Direction::Long, 100.0, "signal"),
            trade(Direction::Short, -50.0, "signal"),
            trade(Direction::Long, 25.0, "margin_call"),
            trade(Direction::Short, 0.0, "signal"),
        ]]);
        let report = tag_stats(&request);
        assert_eq!(report.by_direction.len(), 2);
        let long = &report.by_direction[0];
        assert_eq!(long.tag, "long");
        assert_eq!(long.count, 2);
        assert_eq!(long.wins, 2);
        assert_eq!(long.losses, 0);
        assert_eq!(long.total_pnl, 125.0);
        assert_eq!(long.avg_pnl, 62.5);
        assert_eq!(long.win_rate, 1.0);
        let short = &report.by_direction[1];
        assert_eq!(short.tag, "short");
        assert_eq!(short.count, 2);
        assert_eq!(short.wins, 0);
        assert_eq!(short.losses, 1);
        assert_eq!(short.total_pnl, -50.0);
        assert_eq!(short.avg_pnl, -25.0);
        assert_eq!(short.win_rate, 0.0);
    }

    #[test]
    fn tag_stats_merges_across_instruments_and_preserves_totals() {
        let trades = vec![
            vec![
                trade(Direction::Long, 10.0, "signal"),
                trade(Direction::Short, -4.5, "signal"),
                trade(Direction::Long, 0.0, "end_of_data"),
            ],
            vec![
                trade(Direction::Short, 7.25, "margin_call"),
                trade(Direction::Long, -2.0, "signal"),
            ],
            vec![trade(Direction::Long, 1.0, "signal")],
        ];
        let request = req(trades.clone());
        let report = tag_stats(&request);

        let total_count: usize = trades.iter().flatten().count();
        let total_pnl: f64 = trades.iter().flatten().map(|t| t.pnl).sum();

        for stats in [&report.by_exit_reason, &report.by_direction] {
            let count: usize = stats.iter().map(|s| s.count).sum();
            assert_eq!(count, total_count);
            let pnl: f64 = stats.iter().map(|s| s.total_pnl).sum();
            assert!((pnl - total_pnl).abs() < 1e-12);
            for s in stats {
                assert!(s.count >= 1);
                assert!((s.avg_pnl - s.total_pnl / s.count as f64).abs() < 1e-12);
                assert!((s.win_rate - s.wins as f64 / s.count as f64).abs() < 1e-12);
            }
        }
        // "signal" merges 4 trades across all three instruments.
        let signal = report
            .by_exit_reason
            .iter()
            .find(|s| s.tag == "signal")
            .expect("signal group");
        assert_eq!(signal.count, 4);
        assert_eq!(signal.wins, 2);
        assert_eq!(signal.losses, 2);
        assert!((signal.total_pnl - 4.5).abs() < 1e-12);
    }

    #[test]
    fn tag_stats_no_trades() {
        let report = tag_stats(&req(vec![vec![], vec![]]));
        assert!(report.by_exit_reason.is_empty());
        assert!(report.by_direction.is_empty());
    }
}
