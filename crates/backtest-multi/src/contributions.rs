// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! P&L contribution and attribution for the multi-aggregation report.
//!
//! Each instrument's net P&L is the sum of its trade P&Ls; symbols are
//! then rolled up by asset class (sectors) and by venue. Every trade is
//! counted exactly once in each view, so the three totals always
//! reconcile: `sum(symbols) == sum(sectors) == sum(venues)`.

use std::collections::BTreeMap;

use crate::request::MultiRequest;

/// One instrument's row in the contribution table.
#[derive(Clone, Debug)]
pub struct SymbolContribution {
    /// Venue-qualified instrument id.
    pub instrument_id: String,
    /// Asset class (`CRYPTO`, `EQUITY`, ...).
    pub asset_class: String,
    /// Venue name.
    pub venue: String,
    /// Sum of the instrument's trade P&Ls, in account currency.
    pub net_pnl: f64,
}

/// One group (sector or venue) in the contribution table.
#[derive(Clone, Debug)]
pub struct GroupContribution {
    /// Group key: an asset class or a venue name.
    pub key: String,
    /// Number of instruments in the group.
    pub instruments: usize,
    /// Sum of the group's instruments' net P&L.
    pub net_pnl: f64,
}

/// The contribution section's output: per-symbol rows plus the sector and
/// venue rollups. All three totals reconcile by construction.
#[derive(Clone, Debug)]
pub struct ContributionReport {
    /// One row per instrument, in request order.
    pub symbols: Vec<SymbolContribution>,
    /// Sector (asset-class) groups, sorted by key.
    pub sectors: Vec<GroupContribution>,
    /// Venue groups, sorted by key.
    pub venues: Vec<GroupContribution>,
}

/// Computes the P&L contribution report.
///
/// `symbols` preserves request order; `sectors` and `venues` are grouped
/// by `asset_class` and `venue` respectively and sorted by key for a
/// deterministic report. Groups keep every instrument that appears in the
/// request, including instruments with no trades (their net P&L is `0.0`).
pub fn compute_contributions(req: &MultiRequest) -> ContributionReport {
    let symbols: Vec<SymbolContribution> = req
        .instruments
        .iter()
        .map(|inst| SymbolContribution {
            instrument_id: inst.instrument_id.clone(),
            asset_class: inst.asset_class.clone(),
            venue: inst.venue.clone(),
            net_pnl: inst.trades.iter().map(|t| t.pnl).sum(),
        })
        .collect();

    let sectors = group_by(&symbols, |s| s.asset_class.clone());
    let venues = group_by(&symbols, |s| s.venue.clone());

    ContributionReport {
        symbols,
        sectors,
        venues,
    }
}

/// Rolls the symbol rows up by `key_fn`, sorted by key.
fn group_by(
    symbols: &[SymbolContribution],
    key_fn: impl Fn(&SymbolContribution) -> String,
) -> Vec<GroupContribution> {
    let mut groups: BTreeMap<String, GroupContribution> = BTreeMap::new();
    for s in symbols {
        let entry = groups
            .entry(key_fn(s))
            .or_insert_with(|| GroupContribution {
                key: String::new(),
                instruments: 0,
                net_pnl: 0.0,
            });
        entry.key = key_fn(s);
        entry.instruments += 1;
        entry.net_pnl += s.net_pnl;
    }
    groups.into_values().collect()
}

#[cfg(test)]
mod tests {
    use crate::request::{Direction, InstrumentRun, MultiRequest, TradeRecord};

    use super::{ContributionReport, compute_contributions};

    fn trade(pnl: f64) -> TradeRecord {
        TradeRecord {
            entry_time_ms: 0,
            exit_time_ms: Some(1),
            direction: Direction::Long,
            quantity: 1.0,
            entry_price: 100.0,
            exit_price: Some(100.0 + pnl),
            pnl,
            exit_reason: "signal".to_string(),
            open: false,
        }
    }

    fn inst(id: &str, asset_class: &str, venue: &str, pnls: &[f64]) -> InstrumentRun {
        InstrumentRun {
            instrument_id: id.to_string(),
            venue: venue.to_string(),
            asset_class: asset_class.to_string(),
            market_type: "spot".to_string(),
            initial_equity: 10_000.0,
            equity_curve: vec![(0, 10_000.0)],
            trades: pnls.iter().map(|&p| trade(p)).collect(),
        }
    }

    fn req(instruments: Vec<InstrumentRun>) -> MultiRequest {
        MultiRequest {
            from_ms: 0,
            to_ms: 86_400_000,
            periods_per_year: 252.0,
            rf: 0.0,
            account_currency: "USD".to_string(),
            instruments,
        }
    }

    fn sum(rows: &[super::SymbolContribution]) -> f64 {
        rows.iter().map(|s| s.net_pnl).sum()
    }

    fn sum_groups(rows: &[super::GroupContribution]) -> f64 {
        rows.iter().map(|g| g.net_pnl).sum()
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn sample() -> ContributionReport {
        compute_contributions(&req(vec![
            // CRYPTO on binance: 100 - 40 + 25 = 85.
            inst("BTCUSDT", "CRYPTO", "binance", &[100.0, -40.0, 25.0]),
            // CRYPTO on okx: -10.
            inst("ETHUSDT", "CRYPTO", "okx", &[-10.0]),
            // EQUITY on nasdaq: 200 + 50 = 250.
            inst("AAPL", "EQUITY", "nasdaq", &[200.0, 50.0]),
        ]))
    }

    #[test]
    fn per_symbol_net_pnl_sums_trade_pnls() {
        let report = sample();
        assert_eq!(report.symbols.len(), 3);
        assert_eq!(report.symbols[0].instrument_id, "BTCUSDT");
        assert_eq!(report.symbols[0].asset_class, "CRYPTO");
        assert_eq!(report.symbols[0].venue, "binance");
        assert!(close(report.symbols[0].net_pnl, 85.0));
        assert!(close(report.symbols[1].net_pnl, -10.0));
        assert!(close(report.symbols[2].net_pnl, 250.0));
    }

    #[test]
    fn group_sums_and_counts() {
        let report = sample();
        // Sectors sorted by key: CRYPTO then EQUITY.
        assert_eq!(report.sectors.len(), 2);
        assert_eq!(report.sectors[0].key, "CRYPTO");
        assert_eq!(report.sectors[0].instruments, 2);
        assert!(close(report.sectors[0].net_pnl, 75.0));
        assert_eq!(report.sectors[1].key, "EQUITY");
        assert_eq!(report.sectors[1].instruments, 1);
        assert!(close(report.sectors[1].net_pnl, 250.0));
        // Venues sorted by key: binance, nasdaq, okx.
        assert_eq!(report.venues.len(), 3);
        assert_eq!(report.venues[0].key, "binance");
        assert_eq!(report.venues[0].instruments, 1);
        assert!(close(report.venues[0].net_pnl, 85.0));
        assert_eq!(report.venues[1].key, "nasdaq");
        assert!(close(report.venues[1].net_pnl, 250.0));
        assert_eq!(report.venues[2].key, "okx");
        assert!(close(report.venues[2].net_pnl, -10.0));
    }

    #[test]
    fn totals_reconcile_across_all_views() {
        let report = sample();
        let total: f64 = report.symbols.iter().map(|s| s.net_pnl).sum();
        assert!(close(total, 325.0));
        assert!(close(sum(&report.symbols), sum_groups(&report.sectors)));
        assert!(close(sum(&report.symbols), sum_groups(&report.venues)));
        assert!(close(
            sum_groups(&report.sectors),
            sum_groups(&report.venues)
        ));
    }

    #[test]
    fn instruments_without_trades_still_count() {
        let report = compute_contributions(&req(vec![
            inst("BTCUSDT", "CRYPTO", "binance", &[10.0]),
            inst("SOLUSDT", "CRYPTO", "binance", &[]),
        ]));
        assert_eq!(report.symbols[1].net_pnl, 0.0);
        assert_eq!(report.sectors[0].instruments, 2);
        assert!(close(report.sectors[0].net_pnl, 10.0));
        assert!(close(sum(&report.symbols), sum_groups(&report.sectors)));
    }

    #[test]
    fn negative_and_mixed_pnls_reconcile() {
        let report = compute_contributions(&req(vec![
            inst("AAPL", "EQUITY", "nasdaq", &[-100.0, 30.0]),
            inst("TSLA", "EQUITY", "nasdaq", &[5.0]),
            inst("BND", "BOND", "etf", &[-1.5]),
        ]));
        // Every trade counted exactly once per view.
        assert!(close(sum(&report.symbols), sum_groups(&report.sectors)));
        assert!(close(sum(&report.symbols), sum_groups(&report.venues)));
        assert!(close(sum(&report.symbols), -66.5));
        assert_eq!(report.sectors.len(), 2);
        assert_eq!(report.venues.len(), 2);
    }
}
