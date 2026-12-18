// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! The aggregate report bundle: the JSON-out contract and its entry points.
//!
//! Mirrors [`joseph_backtest_analytics::bundle`]: a request-JSON string in,
//! a contract-JSON string out, with malformed requests answered as
//! `{"error": "..."}` rather than a panic. Every non-finite metric is
//! emitted as JSON `null` (the bundle-layer convention the analytics crate
//! pins), so the Python service and the HTTP layer never see NaN/inf.
//!
//! The bundle carries every summary section: the pooled headline, the
//! per-symbol table, the leaderboard, correlation, contributions, group and
//! time breakdowns, tag statistics, exposure, open trades and drawdown.
//! Per-symbol time breakdowns deliberately stay behind the crate API — they
//! would bloat the summary payload for large groups — and are fetched per
//! instrument when a detail view needs them.

use serde_json::{Value, json};

use crate::breakdown::{self, Bucket, Dimension, GroupRow, TimeRow};
use crate::contributions::{self, ContributionReport, GroupContribution};
use crate::correlation::{self, CorrelationReport};
use crate::drawdown::{self, DrawdownReport};
use crate::exposure::{self, ExposureReport};
use crate::open_trades::{self, OpenTrade};
use crate::persymbol::{self, PerSymbolRow};
use crate::request::MultiRequest;
use crate::summary::{self, Headline, LeaderboardEntry, Rank};
use crate::tags::{self, TagReport, TagStat};
use crate::transforms;

/// Serialises one `f64`, mapping every non-finite value to JSON `null`.
fn num(x: f64) -> Value {
    if x.is_finite() { json!(x) } else { Value::Null }
}

/// Request-JSON → contract-JSON in one call. Malformed requests produce
/// `{"error": "…"}` rather than panicking — the binding contract for the
/// Python service and the HTTP layer alike.
pub fn multi_bundle_json(request_json: &str) -> String {
    match compute_multi_bundle_from_json(request_json) {
        Ok(v) => v.to_string(),
        Err(e) => json!({"error": e}).to_string(),
    }
}

/// Parses a request JSON and computes the aggregate report bundle.
pub fn compute_multi_bundle_from_json(request_json: &str) -> Result<Value, String> {
    let raw: Value = serde_json::from_str(request_json)
        .map_err(|e| format!("request is not valid JSON: {e}"))?;
    let req = MultiRequest::from_value(&raw)?;
    let passthrough = raw.get("meta").cloned().unwrap_or(Value::Null);
    Ok(compute_bundle(&req, &passthrough))
}

/// Assembles the full bundle from a parsed request.
fn compute_bundle(req: &MultiRequest, passthrough: &Value) -> Value {
    let rows = persymbol::compute_per_symbol(req);
    let headline = summary::compute_headline(req, &rows);
    let leaderboard = summary::compute_leaderboard(&rows);
    let corr = correlation::compute_correlation(req);
    let contrib = contributions::compute_contributions(req);
    let tag_report = tags::tag_stats(req);
    let expo = exposure::exposure_report(req);
    let open = open_trades::open_trades(req);
    let dd = drawdown::drawdown_report(req);
    json!({
        "meta": passthrough,
        "headline": headline_json(&headline),
        "pooled_equity": pooled_equity_json(req),
        "per_symbol": rows.iter().map(row_json).collect::<Vec<_>>(),
        "leaderboard": leaderboard.iter().map(entry_json).collect::<Vec<_>>(),
        "correlation": correlation_json(&corr),
        "contributions": contributions_json(&contrib),
        "breakdown": breakdown_json(req, &rows),
        "tags": tags_json(&tag_report),
        "exposure": exposure_json(&expo),
        "open_trades": open.iter().map(open_trade_json).collect::<Vec<_>>(),
        "drawdown": drawdown_json(&dd),
    })
}

fn headline_json(h: &Headline) -> Value {
    json!({
        "instruments": h.instruments,
        "net_pnl": num(h.net_pnl),
        "trades": h.trades,
        "wins": h.wins,
        "losses": h.losses,
        "win_rate": num(h.win_rate),
        "profit_factor": num(h.profit_factor),
        "avg_win": num(h.avg_win),
        "avg_loss": num(h.avg_loss),
        "best_trade": num(h.best_trade),
        "worst_trade": num(h.worst_trade),
        "max_drawdown": num(h.max_drawdown),
        "sharpe": num(h.sharpe),
        "sortino": num(h.sortino),
        "volatility": num(h.volatility),
        "cagr": num(h.cagr),
    })
}

fn row_json(r: &PerSymbolRow) -> Value {
    json!({
        "instrument_id": r.instrument_id,
        "venue": r.venue,
        "asset_class": r.asset_class,
        "market_type": r.market_type,
        "net_pnl": num(r.net_pnl),
        "trades": r.trades,
        "wins": r.wins,
        "losses": r.losses,
        "win_rate": num(r.win_rate),
        "profit_factor": num(r.profit_factor),
        "avg_win": num(r.avg_win),
        "avg_loss": num(r.avg_loss),
        "best_trade": num(r.best_trade),
        "worst_trade": num(r.worst_trade),
        "max_consecutive_wins": r.max_consecutive_wins,
        "max_consecutive_losses": r.max_consecutive_losses,
        "max_drawdown": num(r.max_drawdown),
        "sharpe": num(r.sharpe),
        "sortino": num(r.sortino),
        "volatility": num(r.volatility),
        "cagr": num(r.cagr),
    })
}

fn entry_json(e: &LeaderboardEntry) -> Value {
    json!({
        "metric": e.metric,
        "best": rank_json(&e.best),
        "worst": rank_json(&e.worst),
    })
}

fn rank_json(r: &Option<Rank>) -> Value {
    match r {
        Some(rk) => json!({"instrument_id": rk.instrument_id, "value": num(rk.value)}),
        None => Value::Null,
    }
}

fn correlation_json(c: &CorrelationReport) -> Value {
    json!({
        "labels": c.labels,
        "matrix": c
            .matrix
            .iter()
            .map(|row| row.iter().map(|v| num(*v)).collect::<Vec<_>>())
            .collect::<Vec<_>>(),
        "average_pairwise": num(c.average_pairwise),
        "diversification_score": num(c.diversification_score),
    })
}

fn contributions_json(c: &ContributionReport) -> Value {
    json!({
        "symbols": c
            .symbols
            .iter()
            .map(|s| json!({
                "instrument_id": s.instrument_id,
                "asset_class": s.asset_class,
                "venue": s.venue,
                "net_pnl": num(s.net_pnl),
            }))
            .collect::<Vec<_>>(),
        "sectors": group_contributions_json(&c.sectors),
        "venues": group_contributions_json(&c.venues),
    })
}

fn group_contributions_json(groups: &[GroupContribution]) -> Vec<Value> {
    groups
        .iter()
        .map(|g| {
            json!({
                "key": g.key,
                "instruments": g.instruments,
                "net_pnl": num(g.net_pnl),
            })
        })
        .collect()
}

fn breakdown_json(req: &MultiRequest, rows: &[PerSymbolRow]) -> Value {
    json!({
        "by_asset_class": group_rows_json(&breakdown::group_breakdown(rows, Dimension::AssetClass)),
        "by_venue": group_rows_json(&breakdown::group_breakdown(rows, Dimension::Venue)),
        "by_market_type": group_rows_json(&breakdown::group_breakdown(rows, Dimension::MarketType)),
        "daily_pnl": time_rows_json(&breakdown::time_pnl_pooled(req, Bucket::Day)),
        "weekly_pnl": time_rows_json(&breakdown::time_pnl_pooled(req, Bucket::Week)),
        "monthly_pnl": time_rows_json(&breakdown::time_pnl_pooled(req, Bucket::Month)),
        "yearly_pnl": time_rows_json(&breakdown::time_pnl_pooled(req, Bucket::Year)),
    })
}

fn group_rows_json(rows: &[GroupRow]) -> Vec<Value> {
    rows.iter()
        .map(|r| {
            json!({
                "key": r.key,
                "instruments": r.instruments,
                "net_pnl": num(r.net_pnl),
                "trades": r.trades,
                "wins": r.wins,
                "losses": r.losses,
            })
        })
        .collect()
}

fn time_rows_json(rows: &[TimeRow]) -> Vec<Value> {
    rows.iter()
        .map(|r| json!({"key": r.key, "pnl": num(r.pnl)}))
        .collect()
}

fn tags_json(t: &TagReport) -> Value {
    json!({
        "by_exit_reason": tag_stats_json(&t.by_exit_reason),
        "by_direction": tag_stats_json(&t.by_direction),
    })
}

fn tag_stats_json(stats: &[TagStat]) -> Vec<Value> {
    stats
        .iter()
        .map(|s| {
            json!({
                "tag": s.tag,
                "count": s.count,
                "wins": s.wins,
                "losses": s.losses,
                "total_pnl": num(s.total_pnl),
                "avg_pnl": num(s.avg_pnl),
                "win_rate": num(s.win_rate),
            })
        })
        .collect()
}

fn exposure_json(e: &ExposureReport) -> Value {
    json!({
        "per_instrument": e
            .per_instrument
            .iter()
            .map(|i| json!({
                "instrument_id": i.instrument_id,
                "time_in_market_ms": i.time_in_market_ms,
                "time_in_market_frac": num(i.time_in_market_frac),
            }))
            .collect::<Vec<_>>(),
        "concurrent": json!({
            "max_concurrent": e.concurrent.max_concurrent,
            "avg_concurrent": num(e.concurrent.avg_concurrent),
            "time_with_any_position_ms": e.concurrent.time_with_any_position_ms,
        }),
    })
}

fn open_trade_json(o: &OpenTrade) -> Value {
    json!({
        "instrument_id": o.instrument_id,
        "direction": o.direction,
        "entry_time_ms": o.entry_time_ms,
        "entry_price": num(o.entry_price),
        "quantity": num(o.quantity),
        "pnl": num(o.pnl),
        "exit_reason": o.exit_reason,
    })
}

fn drawdown_json(d: &DrawdownReport) -> Value {
    json!({
        "pooled_max_drawdown": num(d.pooled_max_drawdown),
        "pooled_episodes": d
            .pooled_episodes
            .iter()
            .map(|e| json!({
                "start": e.start,
                "valley": e.valley,
                "end": e.end,
                "days": num(e.days),
                "max_drawdown": num(e.max_drawdown),
                "max_drawdown_99": num(e.max_drawdown_99),
            }))
            .collect::<Vec<_>>(),
        "per_instrument_max_drawdown": d
            .per_instrument_max_drawdown
            .iter()
            .map(|i| json!({
                "instrument_id": i.instrument_id,
                "max_drawdown": num(i.max_drawdown),
            }))
            .collect::<Vec<_>>(),
    })
}

/// The largest number of pooled-equity points the bundle emits. Longer
/// curves are stride-sampled; the cap mirrors the single-run equity-curve
/// limit so the summary payload stays bounded whatever the window length.
const POOLED_EQUITY_MAX_POINTS: usize = 5_000;

/// Serialises the pooled equity curve, stride-sampled to the bundle cap.
fn pooled_equity_json(req: &MultiRequest) -> Value {
    let (ts, eq) = transforms::pooled_equity(&req.instruments);
    let (ts, eq, truncated) = sample_pooled(&ts, &eq, POOLED_EQUITY_MAX_POINTS);
    json!({
        "points": ts
            .iter()
            .copied()
            .zip(eq.iter().copied())
            .map(|(t, e)| json!([t, num(e)]))
            .collect::<Vec<_>>(),
        "truncated": truncated,
    })
}

/// Stride-samples a pooled curve to at most `cap` points (requires
/// `cap >= 2`), always keeping the first and the last point. Returns the
/// sampled curves and whether sampling happened.
fn sample_pooled(ts: &[i64], eq: &[f64], cap: usize) -> (Vec<i64>, Vec<f64>, bool) {
    let n = ts.len();
    if n <= cap {
        return (ts.to_vec(), eq.to_vec(), false);
    }
    let idx: Vec<usize> = (0..cap).map(|i| i * (n - 1) / (cap - 1)).collect();
    (
        idx.iter().map(|&i| ts[i]).collect(),
        idx.iter().map(|&i| eq[i]).collect(),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::{POOLED_EQUITY_MAX_POINTS, sample_pooled};

    #[test]
    fn sampling_keeps_the_ends_and_respects_the_cap() {
        let ts: Vec<i64> = (0..10_001_i64).collect();
        let eq: Vec<f64> = ts.iter().map(|&t| t as f64).collect();
        let (out_ts, out_eq, truncated) = sample_pooled(&ts, &eq, POOLED_EQUITY_MAX_POINTS);
        assert!(truncated);
        assert_eq!(out_ts.len(), POOLED_EQUITY_MAX_POINTS);
        assert_eq!(out_eq.len(), POOLED_EQUITY_MAX_POINTS);
        assert_eq!(out_ts.first(), Some(&0));
        assert_eq!(out_ts.last(), Some(&10_000));
        assert!(out_ts.windows(2).all(|w| w[0] < w[1]));
        assert!(out_eq.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn curves_within_the_cap_pass_through_untouched() {
        let ts = vec![1_i64, 2, 3];
        let eq = vec![1.0_f64, 1.5, 1.25];
        let (out_ts, out_eq, truncated) = sample_pooled(&ts, &eq, POOLED_EQUITY_MAX_POINTS);
        assert!(!truncated);
        assert_eq!(out_ts, ts);
        assert_eq!(out_eq, eq);
    }
}
