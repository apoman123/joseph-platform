// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Strategy signals: ports of the Python service's
//! `signals/domain/signal.py` and `scripts/activations.build_signals`.
//! Their routing and delivery live in [`crate::alerts`].

use super::{activations::StrategyActivation, models::ScriptResult};
use crate::api::snapshot::format_decimal;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::str::FromStr;

/// Returns the hex SHA-256 of `text`.
fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Returns the deterministic id of the signal with dedupe `key`.
pub fn signal_id_for(key: &str) -> String {
    format!("sig-{}", &sha256_hex(key)[..32])
}

/// Converts a float price like Python's `Decimal(repr(price))`.
fn price(value: Option<f64>) -> Option<Decimal> {
    value.and_then(|value| Decimal::from_str(&format!("{value}")).ok())
}

/// Turns the order queued on the newest closed bar of `result` into
/// signals (Python `build_signals`): an exit, an entry, or both for a
/// reversal, exit first.
pub fn build_signals(
    activation: &StrategyActivation,
    tenant_id: &str,
    instrument_id: &str,
    result: &ScriptResult,
    now_ms: u64,
) -> Vec<Value> {
    let closes: Vec<(i64, i64)> = result
        .bar_closes
        .iter()
        .filter_map(|(start, end)| start.parse().ok().map(|start| (start, *end)))
        .collect();
    let Some(&(last_start, close_ms)) = closes.iter().max_by_key(|(start, _)| *start) else {
        return Vec::new();
    };
    let Some(order) = result
        .orders
        .iter()
        .rfind(|order| order.time_ms == last_start && order.status == "pending")
    else {
        return Vec::new();
    };
    let position = result.position_size;
    let mut events = Vec::new();
    if position != 0.0 && (order.action == "close" || (order.action == "long") != (position > 0.0))
    {
        events.push((
            "POSITION_EXITED",
            if position > 0.0 { "LONG" } else { "SHORT" },
        ));
    }
    if order.action != "close" && (position == 0.0 || (order.action == "long") != (position > 0.0))
    {
        events.push((
            "ENTRY_CONFIRMED",
            if order.action == "long" {
                "LONG"
            } else {
                "SHORT"
            },
        ));
    }
    events
        .into_iter()
        .map(|(kind, direction)| {
            let key = [
                "strategy",
                tenant_id,
                &activation.activation_id,
                &activation.source_hash,
                instrument_id,
                &last_start.to_string(),
                kind,
                direction,
            ]
            .join("|");
            let is_entry = kind == "ENTRY_CONFIRMED";
            let (entry, stop, target) = if is_entry {
                (
                    price(Some(order.reference)),
                    price(order.stop),
                    price(order.target),
                )
            } else {
                (None, None, None)
            };
            // Half-even, like Python's quantize; no risk means no rr.
            let rr = match (entry, stop, target) {
                (Some(entry), Some(stop), Some(target)) if entry != stop => Some(
                    ((target - entry).abs() / (entry - stop).abs())
                        .round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven),
                ),
                _ => None,
            };
            let comment = if order.comment.is_empty() {
                if is_entry {
                    "strategy entry"
                } else {
                    "strategy exit"
                }
            } else {
                order.comment.as_str()
            };
            let message = format!(
                "{} {direction} {} on {instrument_id} {}: {comment}",
                activation.name,
                if is_entry { "entry" } else { "exit" },
                activation.tf,
            );
            json!({
                "signal_id": signal_id_for(&key),
                "dedupe_key": key,
                "tenant_id": tenant_id,
                "strategy_id": activation.script_id,
                "strategy_version_id": activation.strategy_version_id,
                "source_hash": activation.source_hash,
                "instrument_id": instrument_id,
                "direction": direction,
                "timeframe": activation.tf,
                "kind": kind,
                "severity": if is_entry { "ENTRY" } else { "INFO" },
                "mode": activation.mode,
                "bar_start_ms": last_start,
                "bar_close_ms": close_ms,
                "evaluated_at_ms": now_ms,
                "data_source": result.feed_state,
                "entry_price": entry.map(format_decimal),
                "stop_price": stop.map(format_decimal),
                "target_price": target.map(format_decimal),
                "rr": rr.map(format_decimal),
                "message": message.chars().take(500).collect::<String>(),
                "condition": null,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Derives ids from keys like Python's `signal_id_for`.
    #[test]
    fn derives_ids_like_python() {
        assert_eq!(signal_id_for("k").len(), 36);
        assert!(signal_id_for("k").starts_with("sig-"));
    }

    /// Builds a strategy result whose newest closed bar queued `order`.
    fn result_with(order: Value) -> ScriptResult {
        serde_json::from_value(json!({
            "script_id": "builtin:x", "version": 0, "kind": "strategy",
            "source_hash": "h", "instrument_id": "mock:perp:BTCUSD", "tf": "1m",
            "bars_count": 1, "feed_state": "DEMO", "data_source": "mock",
            "complete": true, "overlay": true, "plots": [], "fills": [],
            "equity_curve": [], "metrics": {}, "orders": [order],
            "bar_closes": {"0": 60_000},
        }))
        .unwrap()
    }

    /// Rounds reward/risk half-even and leaves it out without a risk.
    #[test]
    fn reward_risk_rounds_half_even_and_needs_a_risk() {
        let activation: StrategyActivation = serde_json::from_value(json!({
            "script_id": "builtin:x", "instrument_ids": ["mock:perp:BTCUSD"], "tf": "1m",
            "activation_id": "act-1", "name": "X", "source_hash": "h",
            "strategy_version_id": "builtin:x:vh", "state": "ACTIVE",
            "created_at_ms": 0, "updated_at_ms": 0,
        }))
        .unwrap();
        let rr = |stop: f64, target: f64| {
            let order = json!({"time_ms": 0, "action": "long", "quantity": 1.0,
                "reference": 100.0, "stop": stop, "target": target, "status": "pending"});
            let signals =
                build_signals(&activation, "t", "mock:perp:BTCUSD", &result_with(order), 1);
            signals[0]["rr"].clone()
        };
        // 1.996: floor would give 1.99; the contract normalizes 2.00 to "2".
        assert_eq!(rr(99.5, 100.998), json!("2"));
        assert_eq!(rr(100.0, 110.0), Value::Null);
    }
}
