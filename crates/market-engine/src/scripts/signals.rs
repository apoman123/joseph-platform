// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Strategy signals and their delivery: ports of the Python service's
//! `signals/domain/signal.py`, `scripts/activations.build_signals`, the
//! routing of `alerts/domain/model.route` and the outbox dispatcher with
//! its UI and Execution senders (`alerts/app/dispatcher.py`,
//! `alerts/adapters/channels.py`).
//!
//! External notification channels (Telegram, WhatsApp, web push, LINE,
//! e-mail, webhooks) and tenant subscriptions are not ported: a delivery to
//! such a channel is dead-lettered with "no sender configured", as in a
//! Python deployment without that channel's credentials.

use super::{activations::StrategyActivation, models::ScriptResult};
use crate::api::{V1, snapshot::format_decimal};
use joseph_market_store::{AlertOutbox, DeliveryRecord, DeliveryStatus};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{str::FromStr, sync::Arc, time::Duration};

/// Modes whose entries are forwarded to the Execution service.
const FORWARDED_MODES: [&str; 3] = ["PAPER", "SHADOW", "AUTO_LIVE"];
/// Deliveries claimed per pass.
const BATCH: u64 = 50;
/// How long a claimed delivery stays hidden from other workers.
const LEASE_MS: u64 = 30_000;
/// Attempts after which a failing delivery is dead-lettered.
const MAX_ATTEMPTS: u32 = 6;
/// HTTP timeout of the Execution sender.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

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

/// Builds the pending delivery of `signal` to `channel` and `target`
/// (Python `new_delivery`).
fn delivery(signal: &Value, channel: &str, target: &str, now_ms: u64) -> DeliveryRecord {
    let signal_id = signal["signal_id"].as_str().unwrap_or_default();
    let key = format!("{signal_id}:{channel}:{target}");
    DeliveryRecord {
        delivery_id: format!("dlv-{}", &sha256_hex(&key)[..12]),
        idempotency_key: key,
        tenant_id: signal["tenant_id"].as_str().unwrap_or_default().to_owned(),
        channel: channel.to_owned(),
        target: target.to_owned(),
        payload: signal.clone(),
        status: DeliveryStatus::Pending,
        attempts: 0,
        next_attempt_ms: now_ms,
        last_error: None,
        created_at_ms: now_ms,
        delivered_at_ms: None,
    }
}

/// Decides the deliveries of a newly recorded `signal` (Python `route`
/// without subscriptions): the tenant's UI stream when the activation
/// allows it, and the Execution service for forwarded entries.
pub fn route(
    signal: &Value,
    channels: &[String],
    forward_execution: bool,
    now_ms: u64,
) -> Vec<DeliveryRecord> {
    let mut deliveries = Vec::new();
    let tenant = signal["tenant_id"].as_str().unwrap_or_default();
    if channels.iter().any(|channel| channel == "UI") {
        deliveries.push(delivery(signal, "UI", &format!("tenant:{tenant}"), now_ms));
    }
    let mode = signal["mode"].as_str().unwrap_or_default();
    if forward_execution && signal["kind"] == "ENTRY_CONFIRMED" && FORWARDED_MODES.contains(&mode) {
        deliveries.push(delivery(signal, "EXECUTION", "execution-engine", now_ms));
    }
    deliveries
}

/// A failed delivery attempt (Python `DeliveryError`).
struct DeliveryError {
    /// Redacted reason.
    message: String,
    /// Whether a retry may succeed.
    retryable: bool,
    /// Delay the channel asked for.
    retry_after_ms: Option<u64>,
}

/// Classifies an Execution response `status` (Python `ExecutionForwarder`):
/// 200, 201 and 202 are delivered; otherwise returns whether a retry may
/// succeed. Execution answers a redelivered signal with 202, so a 409 is a
/// real conflict and is retried, never counted as delivered.
pub fn execution_status(status: u16) -> Result<(), bool> {
    match status {
        200..=202 => Ok(()),
        _ => Err(status >= 500 || matches!(status, 408 | 409 | 425 | 429)),
    }
}

/// Returns the retry delay after `attempts` failures (Python `backoff_ms`).
fn backoff_ms(attempts: u32) -> u64 {
    let exponent = attempts.saturating_sub(1).min(20);
    (2_000_u64 << exponent).min(300_000)
}

/// Sends `record` to its channel.
async fn send(
    v1: &V1,
    http: &reqwest::Client,
    record: &DeliveryRecord,
) -> Option<Result<(), DeliveryError>> {
    let host = v1.scripts.as_ref()?;
    match record.channel.as_str() {
        "UI" => {
            v1.hub.publish(
                "signals",
                "signal.created",
                record.payload.clone(),
                Some(record.tenant_id.clone()),
            );
            Some(Ok(()))
        }
        "EXECUTION" => {
            let token = host.settings.service_token.as_deref()?;
            let base = host
                .settings
                .execution_url
                .as_deref()
                .unwrap_or("http://localhost:8100")
                .trim_end_matches('/');
            let signal_id = record.payload["signal_id"].as_str().unwrap_or_default();
            let outcome = http
                .post(format!("{base}/internal/v1/signals"))
                .header("X-Joseph-Service-Token", token)
                .header("Idempotency-Key", signal_id)
                .json(&record.payload)
                .timeout(SEND_TIMEOUT)
                .send()
                .await;
            Some(match outcome {
                Err(err) => Err(DeliveryError {
                    message: format!(
                        "execution transport error: {}",
                        if err.is_timeout() {
                            "timeout"
                        } else {
                            "connection failed"
                        }
                    ),
                    retryable: true,
                    retry_after_ms: None,
                }),
                Ok(response) => {
                    let status = response.status().as_u16();
                    if let Err(retryable) = execution_status(status) {
                        let retry_after_ms = response
                            .headers()
                            .get("retry-after")
                            .and_then(|value| value.to_str().ok())
                            .and_then(|value| value.parse::<u64>().ok())
                            .map(|seconds| seconds * 1_000);
                        let body = response.text().await.unwrap_or_default();
                        let body: String = body.chars().take(200).collect();
                        Err(DeliveryError {
                            message: format!(
                                "execution returned HTTP {status}: {}",
                                body.replace(token, "***")
                            ),
                            retryable,
                            retry_after_ms,
                        })
                    } else {
                        Ok(())
                    }
                }
            })
        }
        _ => None,
    }
}

/// Delivers the due outbox records once (Python `OutboxWorker.run_once`).
pub async fn deliver_once(v1: &V1, http: &reqwest::Client) {
    let Some(store) = v1.scripts.as_ref().and_then(|host| host.store.clone()) else {
        return;
    };
    let now = v1.clock.now_ms();
    let records = match store.due(now, BATCH, LEASE_MS).await {
        Ok(records) => records,
        Err(err) => {
            eprintln!("outbox pass failed: {err}");
            return;
        }
    };
    for record in records {
        let attempts = record.attempts + 1;
        let outcome = match send(v1, http, &record).await {
            Some(outcome) => outcome,
            None => {
                let error = format!("no sender configured for {}", record.channel);
                let _ = store
                    .mark_failed(&record.delivery_id, attempts, &error, now, true)
                    .await;
                continue;
            }
        };
        let marked = match outcome {
            Ok(()) => {
                store
                    .mark_delivered(&record.delivery_id, now, attempts)
                    .await
            }
            Err(err) => {
                let dead = !err.retryable || attempts >= MAX_ATTEMPTS;
                let delay = err
                    .retry_after_ms
                    .filter(|ms| *ms > 0)
                    .unwrap_or_else(|| backoff_ms(attempts));
                eprintln!(
                    "delivery {} on {} failed (attempt {attempts}): {}",
                    record.delivery_id, record.channel, err.message
                );
                store
                    .mark_failed(
                        &record.delivery_id,
                        attempts,
                        &err.message,
                        now + delay,
                        dead,
                    )
                    .await
            }
        };
        if let Err(err) = marked {
            eprintln!("outbox update failed: {err}");
        }
    }
}

/// Runs the outbox delivery loop of `v1` every alert interval.
pub fn spawn_delivery(v1: Arc<V1>) {
    let Some(interval) = v1.scripts.as_ref().map(|host| host.settings.alert_interval) else {
        return;
    };
    tokio::spawn(async move {
        let http = reqwest::Client::new();
        loop {
            deliver_once(&v1, &http).await;
            tokio::time::sleep(interval).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Derives ids from keys like Python's `signal_id_for` and `stable_id`.
    #[test]
    fn derives_ids_like_python() {
        assert_eq!(signal_id_for("k").len(), 36);
        assert!(signal_id_for("k").starts_with("sig-"));
        assert_eq!(backoff_ms(1), 2_000);
        assert_eq!(backoff_ms(3), 8_000);
        assert_eq!(backoff_ms(12), 300_000);
        let signal = json!({"signal_id": "sig-1", "tenant_id": "t", "kind": "ENTRY_CONFIRMED", "mode": "PAPER"});
        let routed = route(&signal, &["UI".into()], true, 5);
        assert_eq!(routed.len(), 2);
        assert_eq!(routed[0].target, "tenant:t");
        assert_eq!(
            routed[1].idempotency_key,
            "sig-1:EXECUTION:execution-engine"
        );
        assert!(
            route(
                &json!({"kind": "ENTRY_CONFIRMED", "mode": "ALERT_ONLY"}),
                &[],
                true,
                5
            )
            .is_empty()
        );
    }

    /// Retries an Execution 409 instead of counting it delivered.
    #[test]
    fn execution_conflicts_are_retried_not_delivered() {
        assert_eq!(execution_status(202), Ok(()));
        assert_eq!(execution_status(409), Err(true));
        assert_eq!(execution_status(503), Err(true));
        assert_eq!(execution_status(422), Err(false));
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
