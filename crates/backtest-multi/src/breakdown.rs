// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Group and time breakdowns for the multi-instrument aggregate report.
//!
//! [`group_breakdown`] re-aggregates the per-symbol rows along one instrument
//! dimension (asset class, venue or market type), while the `time_pnl_*`
//! functions slice realised P&L into Daily/Weekly/Monthly/Yearly buckets:
//! [`time_pnl_pooled`] over the pooled equity curve and [`time_pnl_symbol`]
//! over a single instrument's own curve. Bucket keys come from the shared
//! `transforms` key functions, so every bar lands in the same calendar
//! bucket everywhere in the report.

use std::collections::BTreeMap;

use crate::persymbol::PerSymbolRow;
use crate::request::MultiRequest;
use crate::transforms;

/// Dimension the per-symbol rows are grouped by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimension {
    /// Group by `asset_class` (`CRYPTO`, `RWA`, `EQUITY`, `BOND`, `UNKNOWN`).
    AssetClass,
    /// Group by `venue` (`binance`, `nasdaq`, …).
    Venue,
    /// Group by `market_type` (`perp`, `spot`, `stock`, `etf`, `rate`).
    MarketType,
}

/// One aggregated breakdown row.
#[derive(Clone, Debug)]
pub struct GroupRow {
    /// The group key (the dimension value).
    pub key: String,
    /// Number of instruments in the group.
    pub instruments: usize,
    /// Sum of the instruments' `net_pnl`, in account currency.
    pub net_pnl: f64,
    /// Total trade count across the group.
    pub trades: usize,
    /// Total winning trades (`pnl > 0`) across the group.
    pub wins: usize,
    /// Total losing trades (`pnl < 0`) across the group.
    pub losses: usize,
}

/// Aggregates per-symbol rows by one dimension, one row per distinct value.
///
/// Rows are sorted by key for stable output. The group `net_pnl` values sum
/// to the same total as the input rows' `net_pnl` values (up to floating
/// point re-association); `instruments`, `trades`, `wins` and `losses` sum
/// exactly. An empty input yields an empty `Vec`.
pub fn group_breakdown(rows: &[PerSymbolRow], dimension: Dimension) -> Vec<GroupRow> {
    let mut groups: BTreeMap<&str, GroupAcc> = BTreeMap::new();
    for row in rows {
        let key = match dimension {
            Dimension::AssetClass => row.asset_class.as_str(),
            Dimension::Venue => row.venue.as_str(),
            Dimension::MarketType => row.market_type.as_str(),
        };
        let acc = groups.entry(key).or_default();
        acc.instruments += 1;
        acc.net_pnl += row.net_pnl;
        acc.trades += row.trades;
        acc.wins += row.wins;
        acc.losses += row.losses;
    }
    groups
        .into_iter()
        .map(|(key, acc)| GroupRow {
            key: key.to_string(),
            instruments: acc.instruments,
            net_pnl: acc.net_pnl,
            trades: acc.trades,
            wins: acc.wins,
            losses: acc.losses,
        })
        .collect()
}

/// Running per-group totals.
#[derive(Default)]
struct GroupAcc {
    instruments: usize,
    net_pnl: f64,
    trades: usize,
    wins: usize,
    losses: usize,
}

/// Calendar granularity of a time P&L breakdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket {
    /// Daily buckets, keyed `"YYYY-MM-DD"`.
    Day,
    /// Weekly buckets, keyed by the ISO Monday `"YYYY-MM-DD"`.
    Week,
    /// Monthly buckets, keyed `"YYYY-MM"`.
    Month,
    /// Yearly buckets, keyed `"YYYY"`.
    Year,
}

/// One time bucket's realised P&L.
#[derive(Clone, Debug)]
pub struct TimeRow {
    /// The bucket key (`"YYYY-MM-DD"`, `"YYYY-MM"` or `"YYYY"`).
    pub key: String,
    /// P&L realised inside the bucket, in account currency.
    pub pnl: f64,
}

/// Realised P&L of the pooled equity curve, bucketed by calendar period.
///
/// The pooled curve comes from `transforms::pooled_equity` (each instrument
/// forward-filled across gaps, then summed); the per-bar P&L is the
/// difference of consecutive pooled equity values, attributed to the bucket
/// of the later bar's timestamp — the bar on which the change was realised.
/// Rows are sorted by key. Fewer than two pooled points yield an empty
/// `Vec`; the bucket `pnl` values always sum to the pooled curve's total
/// change (last minus first).
pub fn time_pnl_pooled(req: &MultiRequest, bucket: Bucket) -> Vec<TimeRow> {
    let (timestamps, pooled) = transforms::pooled_equity(&req.instruments);
    let points: Vec<(i64, f64)> = timestamps.into_iter().zip(pooled).collect();
    bucket_pnl(&points, bucket)
}

/// Realised P&L of one instrument's own equity curve, bucketed by calendar
/// period.
///
/// Same differencing and attribution as [`time_pnl_pooled`], applied to the
/// named instrument's curve as-is (no pooling or forward fill). An unknown
/// `instrument_id` yields an empty `Vec`; so does a curve with fewer than
/// two points.
pub fn time_pnl_symbol(req: &MultiRequest, instrument_id: &str, bucket: Bucket) -> Vec<TimeRow> {
    match req
        .instruments
        .iter()
        .find(|inst| inst.instrument_id == instrument_id)
    {
        Some(inst) => bucket_pnl(&inst.equity_curve, bucket),
        None => Vec::new(),
    }
}

/// Buckets the consecutive-point differences of an oldest-first
/// `(time_ms, equity)` series; each difference lands in the bucket of the
/// later point's timestamp. Keys come from `transforms`, sorted by key.
fn bucket_pnl(points: &[(i64, f64)], bucket: Bucket) -> Vec<TimeRow> {
    if points.len() < 2 {
        return Vec::new();
    }
    let key_of = match bucket {
        Bucket::Day => transforms::day_key,
        Bucket::Week => transforms::week_key,
        Bucket::Month => transforms::month_key,
        Bucket::Year => transforms::year_key,
    };
    let mut sums: BTreeMap<String, f64> = BTreeMap::new();
    for pair in points.windows(2) {
        let pnl = pair[1].1 - pair[0].1;
        *sums.entry(key_of(pair[1].0)).or_insert(0.0) += pnl;
    }
    sums.into_iter()
        .map(|(key, pnl)| TimeRow { key, pnl })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::InstrumentRun;

    /// 2026-06-01T00:00:00Z, an ISO Monday.
    const MON: i64 = 1_780_272_000_000;
    const DAY: i64 = 86_400_000;

    fn row(
        asset_class: &str,
        venue: &str,
        market_type: &str,
        net_pnl: f64,
        trades: usize,
        wins: usize,
        losses: usize,
    ) -> PerSymbolRow {
        PerSymbolRow {
            instrument_id: format!("{venue}:{market_type}:{asset_class}"),
            venue: venue.to_string(),
            asset_class: asset_class.to_string(),
            market_type: market_type.to_string(),
            net_pnl,
            trades,
            wins,
            losses,
            win_rate: f64::NAN,
            profit_factor: f64::NAN,
            avg_win: 0.0,
            avg_loss: 0.0,
            best_trade: f64::NAN,
            worst_trade: f64::NAN,
            max_consecutive_wins: 0,
            max_consecutive_losses: 0,
            max_drawdown: 0.0,
            sharpe: f64::NAN,
            sortino: f64::NAN,
            volatility: 0.0,
            cagr: 0.0,
        }
    }

    fn inst(id: &str, curve: Vec<(i64, f64)>) -> InstrumentRun {
        InstrumentRun {
            instrument_id: id.to_string(),
            venue: "binance".to_string(),
            asset_class: "CRYPTO".to_string(),
            market_type: "spot".to_string(),
            initial_equity: 100.0,
            equity_curve: curve,
            trades: Vec::new(),
        }
    }

    fn req(instruments: Vec<InstrumentRun>) -> MultiRequest {
        MultiRequest {
            from_ms: MON,
            to_ms: MON + 3 * DAY,
            periods_per_year: 252.0,
            rf: 0.0,
            account_currency: "USD".to_string(),
            instruments,
        }
    }

    #[test]
    fn group_breakdown_by_asset_class() {
        let rows = vec![
            row("CRYPTO", "binance", "spot", 100.0, 10, 6, 4),
            row("CRYPTO", "binance", "perp", -20.0, 5, 2, 3),
            row("EQUITY", "nasdaq", "stock", 50.0, 4, 3, 1),
        ];
        let groups = group_breakdown(&rows, Dimension::AssetClass);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].key, "CRYPTO");
        assert_eq!(
            (
                groups[0].instruments,
                groups[0].net_pnl,
                groups[0].trades,
                groups[0].wins,
                groups[0].losses
            ),
            (2, 80.0, 15, 8, 7)
        );
        assert_eq!(groups[1].key, "EQUITY");
        assert_eq!(
            (
                groups[1].instruments,
                groups[1].net_pnl,
                groups[1].trades,
                groups[1].wins,
                groups[1].losses
            ),
            (1, 50.0, 4, 3, 1)
        );
    }

    #[test]
    fn group_breakdown_by_venue_and_market_type() {
        let rows = vec![
            row("CRYPTO", "binance", "spot", 100.0, 10, 6, 4),
            row("CRYPTO", "binance", "perp", -20.0, 5, 2, 3),
            row("EQUITY", "nasdaq", "stock", 50.0, 4, 3, 1),
        ];
        let by_venue = group_breakdown(&rows, Dimension::Venue);
        assert_eq!(
            by_venue
                .iter()
                .map(|g| (g.key.as_str(), g.instruments, g.net_pnl))
                .collect::<Vec<_>>(),
            vec![("binance", 2, 80.0), ("nasdaq", 1, 50.0)]
        );
        let by_market = group_breakdown(&rows, Dimension::MarketType);
        assert_eq!(
            by_market
                .iter()
                .map(|g| (g.key.as_str(), g.net_pnl))
                .collect::<Vec<_>>(),
            vec![("perp", -20.0), ("spot", 100.0), ("stock", 50.0)]
        );
        assert!(group_breakdown(&[], Dimension::Venue).is_empty());
    }

    #[test]
    fn group_breakdown_preserves_total_pnl() {
        let rows = vec![
            row("CRYPTO", "binance", "spot", 100.37, 10, 6, 4),
            row("CRYPTO", "kraken", "spot", -33.11, 7, 3, 4),
            row("EQUITY", "nasdaq", "stock", 7.05, 2, 2, 0),
            row("RWA", "coinbase", "spot", -0.5, 1, 0, 1),
        ];
        let total: f64 = rows.iter().map(|r| r.net_pnl).sum();
        for dim in [
            Dimension::AssetClass,
            Dimension::Venue,
            Dimension::MarketType,
        ] {
            let groups = group_breakdown(&rows, dim);
            let grouped: f64 = groups.iter().map(|g| g.net_pnl).sum();
            assert!(
                (grouped - total).abs() < 1e-9,
                "dimension {dim:?}: {grouped} != {total}"
            );
            let count: usize = groups.iter().map(|g| g.instruments).sum();
            assert_eq!(count, rows.len());
        }
    }

    #[test]
    fn time_pnl_pooled_hand_computed() {
        // A: 100 Mon, 110 Tue, 105 Wed.  B: 50 Mon, (gap Tue), 70 Wed.
        // Pooled: Mon 150, Tue 160, Wed 175.  Diffs land on Tue (+10) and
        // Wed (+15); all three days sit in the ISO week starting Mon.
        let request = req(vec![
            inst(
                "A",
                vec![(MON, 100.0), (MON + DAY, 110.0), (MON + 2 * DAY, 105.0)],
            ),
            inst("B", vec![(MON, 50.0), (MON + 2 * DAY, 70.0)]),
        ]);
        let days = time_pnl_pooled(&request, Bucket::Day);
        assert_eq!(
            days.iter()
                .map(|r| (r.key.as_str(), r.pnl))
                .collect::<Vec<_>>(),
            vec![("2026-06-02", 10.0), ("2026-06-03", 15.0)]
        );
        let weeks = time_pnl_pooled(&request, Bucket::Week);
        assert_eq!(
            weeks
                .iter()
                .map(|r| (r.key.as_str(), r.pnl))
                .collect::<Vec<_>>(),
            vec![("2026-06-01", 25.0)]
        );
        let months = time_pnl_pooled(&request, Bucket::Month);
        assert_eq!(
            months
                .iter()
                .map(|r| (r.key.as_str(), r.pnl))
                .collect::<Vec<_>>(),
            vec![("2026-06", 25.0)]
        );
        let years = time_pnl_pooled(&request, Bucket::Year);
        assert_eq!(
            years
                .iter()
                .map(|r| (r.key.as_str(), r.pnl))
                .collect::<Vec<_>>(),
            vec![("2026", 25.0)]
        );
    }

    #[test]
    fn time_pnl_pooled_sums_to_total_change() {
        // Clean values: the telescoped sum is exact.
        let request = req(vec![
            inst(
                "A",
                vec![(MON, 100.0), (MON + DAY, 110.0), (MON + 2 * DAY, 105.0)],
            ),
            inst("B", vec![(MON, 50.0), (MON + 2 * DAY, 70.0)]),
        ]);
        let (_, pooled) = transforms::pooled_equity(&request.instruments);
        let expected = pooled[pooled.len() - 1] - pooled[0];
        let days = time_pnl_pooled(&request, Bucket::Day);
        let summed: f64 = days.iter().map(|r| r.pnl).sum();
        assert!((summed - expected).abs() < 1e-12);
        assert_eq!(summed, 25.0);

        // Messier values: still within floating-point tolerance.
        let request = req(vec![
            inst(
                "A",
                vec![(MON, 100.37), (MON + DAY, 98.11), (MON + 2 * DAY, 101.05)],
            ),
            inst("B", vec![(MON + DAY, 42.7), (MON + 2 * DAY, 39.99)]),
        ]);
        let (_, pooled) = transforms::pooled_equity(&request.instruments);
        let expected = pooled[pooled.len() - 1] - pooled[0];
        let summed: f64 = time_pnl_pooled(&request, Bucket::Week)
            .iter()
            .map(|r| r.pnl)
            .sum();
        assert!((summed - expected).abs() < 1e-9);
    }

    #[test]
    fn time_pnl_symbol_own_curve() {
        let request = req(vec![
            inst(
                "A",
                vec![(MON, 100.0), (MON + DAY, 110.0), (MON + 2 * DAY, 105.0)],
            ),
            inst("B", vec![(MON, 50.0)]),
        ]);
        let days = time_pnl_symbol(&request, "A", Bucket::Day);
        assert_eq!(
            days.iter()
                .map(|r| (r.key.as_str(), r.pnl))
                .collect::<Vec<_>>(),
            vec![("2026-06-02", 10.0), ("2026-06-03", -5.0)]
        );
        // Single-point curve: no differences, no rows.
        assert!(time_pnl_symbol(&request, "B", Bucket::Day).is_empty());
        // Unknown instrument: documented empty result.
        assert!(time_pnl_symbol(&request, "nope", Bucket::Day).is_empty());
    }

    #[test]
    fn time_pnl_bucket_boundaries() {
        // Sun 2026-06-07 -> Mon 2026-06-08: the change lands on the new
        // ISO week and the new day.
        let request = req(vec![inst(
            "A",
            vec![(MON + 6 * DAY, 100.0), (MON + 7 * DAY, 110.0)],
        )]);
        let weeks = time_pnl_pooled(&request, Bucket::Week);
        assert_eq!(
            weeks
                .iter()
                .map(|r| (r.key.as_str(), r.pnl))
                .collect::<Vec<_>>(),
            vec![("2026-06-08", 10.0)]
        );
        // Tue 2026-06-30 -> Wed 2026-07-01: the change lands in July.
        let request = req(vec![inst(
            "A",
            vec![(MON + 29 * DAY, 100.0), (MON + 30 * DAY, 120.0)],
        )]);
        let months = time_pnl_pooled(&request, Bucket::Month);
        assert_eq!(
            months
                .iter()
                .map(|r| (r.key.as_str(), r.pnl))
                .collect::<Vec<_>>(),
            vec![("2026-07", 20.0)]
        );
    }

    #[test]
    fn time_pnl_degenerate_inputs() {
        // No instruments: the pooled curve is empty.
        let request = req(Vec::new());
        assert!(time_pnl_pooled(&request, Bucket::Day).is_empty());
        // One pooled point: no differences.
        let request = req(vec![inst("A", vec![(MON, 100.0)])]);
        assert!(time_pnl_pooled(&request, Bucket::Day).is_empty());
    }
}
