// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Host-side reconciliation of simulated fills against the source candles,
//! a port of the Python service's `scripts/accounting.py`: the host never
//! trusts a script's balances and recomputes equity, metrics and round
//! trips from verified fills.

use super::models::{PlotPoint, ScriptResult, ScriptRun, SimulatedFill, StrategyTrade};
use crate::api::error::V1Error;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Returns whether `a` and `b` are close like Python's `math.isclose`.
fn is_close(a: f64, b: f64, rel_tol: f64, abs_tol: f64) -> bool {
    a == b || (a - b).abs() <= (rel_tol * a.abs().max(b.abs())).max(abs_tol)
}

/// Returns `magnitude` with the sign of `sign` (Python `math.copysign`).
fn copysign(magnitude: f64, sign: f64) -> f64 {
    magnitude.abs().copysign(sign)
}

/// Recomputes the performance of a strategy `result` from its fills over
/// the authoritative `bars` and the run's settings in `request`; other
/// roles pass through.
pub fn reconcile(
    mut result: ScriptResult,
    bars: &[Value],
    request: &ScriptRun,
) -> Result<ScriptResult, V1Error> {
    if result.kind != "strategy" {
        return Ok(result);
    }
    let field = |bar: &Value, name: &str| bar[name].as_f64().unwrap_or(f64::NAN);
    let time = |bar: &Value| bar["time_ms"].as_i64().unwrap_or_default();
    let by_time: HashMap<i64, &SimulatedFill> = result
        .fills
        .iter()
        .map(|fill| (fill.time_ms, fill))
        .collect();
    let starts: HashSet<i64> = bars.iter().skip(1).map(time).collect();
    if by_time.len() != result.fills.len() || !by_time.keys().all(|t| starts.contains(t)) {
        return Err(V1Error::validation(
            "simulated fills require distinct next-bar source timestamps",
        ));
    }
    let mut cash = request.initial_equity;
    let mut position = 0.0_f64;
    let mut peak = cash;
    let mut drawdown = 0.0_f64;
    let mut fees = 0.0_f64;
    let mut curve = Vec::with_capacity(bars.len());
    for bar in bars {
        if let Some(fill) = by_time.get(&time(bar)) {
            let change = if fill.side == "buy" {
                fill.quantity
            } else {
                -fill.quantity
            };
            let open = field(bar, "open");
            let price = open * (1.0 + copysign(request.slippage_bps / 10_000.0, change));
            let fee = change.abs() * price * request.commission_bps / 10_000.0;
            let desired = position + change;
            let effect =
                if desired == 0.0 || (position * desired > 0.0 && desired.abs() < position.abs()) {
                    "exit"
                } else if position * desired < 0.0 {
                    "reversal"
                } else {
                    "entry"
                };
            let marked = cash + position * open;
            let valid = is_close(fill.price, price, 1e-10, 0.0)
                && is_close(fill.fee, fee, 1e-10, 1e-9)
                && fill.effect == effect
                && desired.abs() <= 1e9
                && (desired == 0.0 || desired.abs() * price + fee <= marked.max(0.0) + 1e-7);
            if !valid {
                return Err(V1Error::validation(
                    "simulated fill does not reconcile with source prices, costs or account limits",
                ));
            }
            cash -= change * price + fee;
            position = desired;
            fees += fee;
        }
        let equity = cash + position * field(bar, "close");
        if !equity.is_finite() {
            return Err(V1Error::validation("simulated equity is not finite"));
        }
        peak = peak.max(equity);
        drawdown = drawdown.max(if peak > 0.0 {
            (peak - equity) / peak * 100.0
        } else {
            0.0
        });
        curve.push(PlotPoint {
            time_ms: time(bar),
            value: Some(equity),
            color: None,
            hidden: None,
        });
    }
    let initial = request.initial_equity;
    let final_equity = curve
        .last()
        .and_then(|point| point.value)
        .unwrap_or(initial);
    let mut metrics = BTreeMap::from([
        ("initial_equity".to_owned(), initial),
        ("final_equity".to_owned(), final_equity),
        ("net_profit".to_owned(), final_equity - initial),
        (
            "return_pct".to_owned(),
            (final_equity / initial - 1.0) * 100.0,
        ),
        ("max_drawdown_pct".to_owned(), drawdown),
        ("fill_count".to_owned(), result.fills.len() as f64),
        ("fees".to_owned(), fees),
    ]);
    for name in ["unfilled_intents", "rejected_orders"] {
        let value = result.metrics.get(name).copied().unwrap_or(0.0);
        if value.fract() != 0.0 || !(0.0..=bars.len() as f64).contains(&value) {
            return Err(V1Error::validation(
                "invalid simulated order diagnostic count",
            ));
        }
        metrics.insert(name.to_owned(), value);
    }
    let trades = round_trips(&result.fills);
    let closed: Vec<&StrategyTrade> = trades.iter().filter(|trade| trade.pnl.is_some()).collect();
    metrics.insert("trade_count".to_owned(), closed.len() as f64);
    let wins = closed
        .iter()
        .filter(|trade| trade.pnl.unwrap_or(0.0) > 0.0)
        .count();
    metrics.insert(
        "win_rate_pct".to_owned(),
        if closed.is_empty() {
            0.0
        } else {
            wins as f64 / closed.len() as f64 * 100.0
        },
    );
    result.equity_curve = curve;
    result.metrics = metrics;
    result.trades = trades;
    result.position_size = position;
    Ok(result)
}

/// The fills of one round trip being accumulated (Python `_OpenTrade`).
struct OpenTrade {
    /// 1 for long, -1 for short.
    sign: f64,
    /// Opening fill bar start.
    entry_time_ms: i64,
    /// Current absolute quantity.
    size: f64,
    /// Largest absolute quantity held.
    peak: f64,
    /// Quantity opened.
    opened: f64,
    /// Quote notional of the opening fills.
    open_cost: f64,
    /// Quantity closed.
    closed: f64,
    /// Quote notional of the closing fills.
    close_value: f64,
    /// Commissions.
    fees: f64,
}

impl OpenTrade {
    /// Describes the trade, closed at `time_ms` or still open.
    fn finish(&self, time_ms: Option<i64>) -> StrategyTrade {
        let entry_price = self.open_cost / self.opened;
        let exit_price = (self.closed != 0.0).then(|| self.close_value / self.closed);
        let (pnl, return_pct) = match (time_ms, exit_price) {
            (Some(_), Some(exit)) => {
                let pnl = self.sign * (exit - entry_price) * self.closed - self.fees;
                (Some(pnl), Some(pnl / (entry_price * self.closed) * 100.0))
            }
            _ => (None, None),
        };
        StrategyTrade {
            direction: if self.sign > 0.0 { "LONG" } else { "SHORT" }.into(),
            entry_time_ms: self.entry_time_ms,
            exit_time_ms: time_ms,
            quantity: self.peak,
            entry_price,
            exit_price: time_ms.and(exit_price),
            fees: self.fees,
            pnl,
            return_pct,
        }
    }
}

/// Pairs verified `fills` into round trips (Python `round_trips`).
pub fn round_trips(fills: &[SimulatedFill]) -> Vec<StrategyTrade> {
    let mut trades = Vec::new();
    let mut position = 0.0_f64;
    let mut current: Option<OpenTrade> = None;
    for fill in fills {
        let change = if fill.side == "buy" {
            fill.quantity
        } else {
            -fill.quantity
        };
        let mut remaining = change.abs();
        if let Some(trade) = current.as_mut()
            && position * change < 0.0
        {
            let closing = position.abs().min(remaining);
            trade.size -= closing;
            trade.closed += closing;
            trade.close_value += closing * fill.price;
            trade.fees += fill.fee * closing / change.abs();
            remaining -= closing;
            position += copysign(closing, change);
            if is_close(position, 0.0, 1e-9, 1e-12) {
                position = 0.0;
                trades.push(trade.finish(Some(fill.time_ms)));
                current = None;
            }
        }
        if remaining > 1e-12 {
            let trade = current.get_or_insert_with(|| OpenTrade {
                sign: if change > 0.0 { 1.0 } else { -1.0 },
                entry_time_ms: fill.time_ms,
                size: 0.0,
                peak: 0.0,
                opened: 0.0,
                open_cost: 0.0,
                closed: 0.0,
                close_value: 0.0,
                fees: 0.0,
            });
            trade.size += remaining;
            trade.peak = trade.peak.max(trade.size);
            trade.opened += remaining;
            trade.open_cost += remaining * fill.price;
            trade.fees += fill.fee * remaining / change.abs();
            position += copysign(remaining, change);
        }
    }
    if let Some(trade) = current {
        trades.push(trade.finish(None));
    }
    trades
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a fill.
    fn fill(time_ms: i64, side: &str, quantity: f64, price: f64) -> SimulatedFill {
        SimulatedFill {
            time_ms,
            side: side.into(),
            quantity,
            price,
            fee: 0.0,
            effect: "entry".into(),
        }
    }

    /// Pairs a long round trip and leaves a reversal's remainder open.
    #[test]
    fn pairs_round_trips_like_python() {
        let trades = round_trips(&[
            fill(1, "buy", 2.0, 100.0),
            fill(2, "sell", 2.0, 110.0),
            fill(3, "sell", 1.0, 120.0),
            fill(4, "buy", 3.0, 100.0),
        ]);
        assert_eq!(trades.len(), 3);
        assert_eq!(trades[0].pnl, Some(20.0));
        assert_eq!(trades[1].direction, "SHORT");
        assert_eq!(trades[1].pnl, Some(20.0));
        assert_eq!(
            (trades[2].direction.as_str(), trades[2].pnl),
            ("LONG", None)
        );
        assert_eq!(trades[2].quantity, 2.0);
    }
}
