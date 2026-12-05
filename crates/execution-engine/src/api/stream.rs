// SPDX-License-Identifier: AGPL-3.0-only
//! `WS /v1/stream/user`: the authenticated user stream (port of the
//! `user_stream` endpoint of `api/routers/system.py`).
//!
//! The token comes from `?token=` or `Authorization: Bearer`. The socket is
//! accepted first; an unauthenticated client gets one `error` envelope and
//! close code 1008. Clients send `{"action": "subscribe", "channels":
//! [{"channel": ..., "account_id": ...}], "last_sequence": n}` (answered
//! with `subscribed`, then a replay or `snapshot_required`) and
//! `{"action": "ping"}` (answered with a `heartbeat`). Idle connections
//! get a heartbeat every `stream_heartbeat_ms`.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use axum::response::Response;
use serde_json::{Value, json};

use super::error::envelope;
use super::{AppState, bearer, resolve_token};
use crate::streams::{Filter, Subscription};

/// Channels a client may subscribe to.
const STREAM_CHANNELS: &[&str] = &["orders", "fills", "positions", "account", "risk"];
/// Close code of a policy violation (unauthenticated).
const POLICY_VIOLATION: u16 = 1008;

/// Upgrades the connection and serves the user stream.
pub(super) async fn user_stream(
    State(engine): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    let token = query
        .get("token")
        .filter(|t| !t.is_empty())
        .cloned()
        .or_else(|| {
            bearer(
                headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok()),
            )
        });
    let principal = resolve_token(&engine.settings, token.as_deref());
    upgrade.on_upgrade(move |socket| async move {
        match principal {
            Some(principal) => serve(engine, socket, &principal.tenant_id).await,
            None => refuse(engine, socket).await,
        }
    })
}

/// Sends `value` as a text frame; false when the socket is gone.
async fn send(socket: &mut WebSocket, value: &Value) -> bool {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .is_ok()
}

/// Sends the `UNAUTHENTICATED` envelope and closes with 1008.
async fn refuse(engine: AppState, mut socket: WebSocket) {
    let body = envelope("UNAUTHENTICATED", "valid token required", false, &[]);
    let message = engine.hub.control("anonymous", "error", &body);
    if send(&mut socket, &message).await {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: POLICY_VIOLATION,
                reason: "".into(),
            })))
            .await;
    }
}

/// Applies a `subscribe` `message` of `tenant_id` to `sub`; returns the
/// envelopes to send (subscribed, then replay or snapshot_required).
fn subscribe(
    engine: &AppState,
    tenant_id: &str,
    sub: &Subscription,
    message: &Value,
) -> Vec<Value> {
    let specs: Vec<&Value> = message
        .get("channels")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter(|c| c.is_object()).collect())
        .unwrap_or_default();
    let channels: BTreeSet<String> = specs
        .iter()
        .filter_map(|c| c.get("channel"))
        .map(|c| match c {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .filter(|c| STREAM_CHANNELS.contains(&c.as_str()))
        .collect();
    let account_id = specs.iter().find_map(|c| {
        c.get("account_id")
            .filter(|a| !a.is_null() && *a != "" && *a != false)
            .map(|a| match a {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
    });
    sub.set_filter(Filter {
        channels: channels.clone(),
        account_id,
    });
    let sorted: Vec<&String> = channels.iter().collect();
    let mut out = vec![engine.hub.control(
        tenant_id,
        "subscribed",
        &json!({"channels": sorted, "sequence": engine.hub.current_sequence(tenant_id)}),
    )];
    if let Some(last) = message.get("last_sequence").and_then(Value::as_i64) {
        let newest = engine.hub.current_sequence(tenant_id);
        let replayed = u64::try_from(last)
            .ok()
            .and_then(|last| engine.hub.replay(sub, last));
        match replayed {
            Some(missed) => out.extend(missed),
            None => {
                let reason = if u64::try_from(last).is_ok_and(|l| l > newest) {
                    "server restarted"
                } else {
                    "replay window exceeded"
                };
                out.push(engine.hub.control(
                    tenant_id,
                    "snapshot_required",
                    &json!({"reason": reason, "channels": sorted}),
                ));
            }
        }
    }
    out
}

/// Serves an authenticated connection of `tenant_id` until either side
/// ends it.
async fn serve(engine: AppState, mut socket: WebSocket, tenant_id: &str) {
    let mut sub = engine.hub.subscribe(tenant_id);
    let heartbeat = Duration::from_millis(engine.settings.stream_heartbeat_ms);
    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let Some(Ok(frame)) = incoming else { break };
                let text = match frame {
                    Message::Text(text) => text.to_string(),
                    Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Message::Close(_) => break,
                    _ => continue,
                };
                // Python's receive_json fails on malformed JSON and ends
                // the connection.
                let Ok(message) = serde_json::from_str::<Value>(&text) else { break };
                if !message.is_object() {
                    continue;
                }
                let replies = match message.get("action").and_then(Value::as_str) {
                    Some("ping") => vec![engine.hub.control(tenant_id, "heartbeat", &json!({}))],
                    Some("subscribe") => subscribe(&engine, tenant_id, &sub, &message),
                    _ => Vec::new(),
                };
                for reply in replies {
                    if !send(&mut socket, &reply).await {
                        break;
                    }
                }
            }
            published = tokio::time::timeout(heartbeat, sub.receiver.recv()) => {
                let envelope = match published {
                    Ok(Some(envelope)) => envelope,
                    Ok(None) => break,
                    Err(_) => engine.hub.control(tenant_id, "heartbeat", &json!({})),
                };
                if !send(&mut socket, &envelope).await {
                    break;
                }
            }
        }
    }
    engine.hub.unsubscribe(sub.id);
}
