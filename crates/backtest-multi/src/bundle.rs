// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! The aggregate report bundle: the JSON-out contract and its entry points.
//!
//! Mirrors [`joseph_backtest_analytics::bundle`]: a request-JSON string in,
//! a contract-JSON string out, with malformed requests answered as
//! `{"error": "..."}` rather than a panic. Every non-finite metric is
//! emitted as JSON `null` (the bundle-layer convention the analytics crate
//! pins), so the Python service and the HTTP layer never see NaN/inf.

use serde_json::{Value, json};

use crate::persymbol::{self, PerSymbolRow};
use crate::request::MultiRequest;
use crate::summary::{self, Headline, LeaderboardEntry, Rank};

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
    json!({
        "meta": passthrough,
        "headline": headline_json(&headline),
        "per_symbol": rows.iter().map(row_json).collect::<Vec<_>>(),
        "leaderboard": leaderboard.iter().map(entry_json).collect::<Vec<_>>(),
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
