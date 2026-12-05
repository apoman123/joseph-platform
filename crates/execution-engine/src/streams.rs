// SPDX-License-Identifier: AGPL-3.0-only
//! Per-tenant user stream hub with sequence numbers and a replay window
//! (port of `platform/streams.py`).
//!
//! Every published event gets the tenant's next sequence number and is
//! kept in a ring of the last 1000 events, so a reconnecting client can
//! resume from `last_sequence` or is told to re-snapshot.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use joseph_execution_core::ids;
use joseph_execution_core::ports::{Clock, EventPublisher};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// Events kept per tenant for replay.
pub const DEFAULT_RETENTION: usize = 1000;

/// Channel and account filter of one subscription.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Subscribed channels; empty means every channel.
    pub channels: BTreeSet<String>,
    /// Account filter, if any.
    pub account_id: Option<String>,
}

impl Filter {
    /// Checks whether `envelope` of `account_id` passes the filter; kill
    /// switch events pass any channel filter.
    pub fn wants(&self, envelope: &Value, account_id: Option<&str>) -> bool {
        let channel = envelope.get("channel").and_then(Value::as_str);
        if !self.channels.is_empty() && !channel.is_some_and(|c| self.channels.contains(c)) {
            return envelope.get("type").and_then(Value::as_str) == Some("risk.kill_switch");
        }
        !matches!(
            (&self.account_id, account_id),
            (Some(mine), Some(theirs)) if mine != theirs
        )
    }
}

/// A live subscription: its receiver and a shared, updatable filter.
#[derive(Debug)]
pub struct Subscription {
    /// Subscription id within the hub.
    pub id: u64,
    /// Subscribed tenant.
    pub tenant_id: String,
    /// Filter the reader task updates on `subscribe` messages.
    pub filter: Arc<Mutex<Filter>>,
    /// Envelopes published to the subscriber.
    pub receiver: UnboundedReceiver<Value>,
}

impl Subscription {
    /// Replaces the filter with `filter`.
    pub fn set_filter(&self, filter: Filter) {
        *self.filter.lock().unwrap_or_else(PoisonError::into_inner) = filter;
    }

    /// Returns a copy of the current filter.
    pub fn current_filter(&self) -> Filter {
        self.filter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// A subscriber as the hub keeps it.
#[derive(Debug)]
struct Subscriber {
    /// Subscription id.
    id: u64,
    /// Tenant.
    tenant_id: String,
    /// Shared filter.
    filter: Arc<Mutex<Filter>>,
    /// Sending side of the subscriber's queue.
    sender: UnboundedSender<Value>,
}

/// Mutable hub state.
#[derive(Debug, Default)]
struct HubState {
    /// Last sequence number per tenant.
    sequence: BTreeMap<String, u64>,
    /// Retained envelopes and their account per tenant.
    rings: BTreeMap<String, VecDeque<(Value, Option<String>)>>,
    /// Live subscribers.
    subscribers: Vec<Subscriber>,
    /// Next subscription id.
    next_id: u64,
}

/// Fan-out hub of user stream events; implements the core's publisher.
pub struct UserStreamHub {
    /// Time source of event timestamps.
    clock: Arc<dyn Clock>,
    /// Events kept per tenant.
    retention: usize,
    /// State.
    state: Mutex<HubState>,
}

impl std::fmt::Debug for UserStreamHub {
    /// Writes the retention only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserStreamHub")
            .field("retention", &self.retention)
            .finish_non_exhaustive()
    }
}

impl UserStreamHub {
    /// Returns a hub stamping events with `clock` and keeping `retention`
    /// events per tenant.
    pub fn new(clock: Arc<dyn Clock>, retention: usize) -> Self {
        Self {
            clock,
            retention,
            state: Mutex::new(HubState::default()),
        }
    }

    /// Locks the state.
    fn state(&self) -> std::sync::MutexGuard<'_, HubState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Builds the envelope of `event_type` on `channel` with `payload` for
    /// `tenant_id` at `sequence`.
    fn build(
        &self,
        event_type: &str,
        channel: Option<&str>,
        payload: &Value,
        sequence: u64,
    ) -> Value {
        let now = self.clock.now_ms();
        json!({
            "type": event_type,
            "event_id": ids::uuid7(Some(now)),
            "schema_version": 1,
            "sequence": sequence,
            "event_ts_ms": now,
            "correlation_id": null,
            "channel": channel,
            "payload": payload,
        })
    }

    /// Returns a control envelope (heartbeat, subscribed, error, ...) for
    /// `tenant_id` at its current sequence, without advancing it.
    pub fn control(&self, tenant_id: &str, event_type: &str, payload: &Value) -> Value {
        let sequence = self.current_sequence(tenant_id);
        self.build(event_type, None, payload, sequence)
    }

    /// Registers a subscriber of `tenant_id` without a filter.
    pub fn subscribe(&self, tenant_id: &str) -> Subscription {
        let (sender, receiver) = unbounded_channel();
        let filter = Arc::new(Mutex::new(Filter::default()));
        let mut state = self.state();
        state.next_id += 1;
        let id = state.next_id;
        state.subscribers.push(Subscriber {
            id,
            tenant_id: tenant_id.to_owned(),
            filter: Arc::clone(&filter),
            sender,
        });
        Subscription {
            id,
            tenant_id: tenant_id.to_owned(),
            filter,
            receiver,
        }
    }

    /// Removes the subscription `id`.
    pub fn unsubscribe(&self, id: u64) {
        self.state().subscribers.retain(|s| s.id != id);
    }

    /// Returns the retained envelopes after `last_sequence` that pass the
    /// filter of `sub`, or `None` when the client must re-snapshot (the
    /// sequence is ahead of the server, i.e. it restarted, or older than
    /// the replay window).
    pub fn replay(&self, sub: &Subscription, last_sequence: u64) -> Option<Vec<Value>> {
        let filter = sub.current_filter();
        let state = self.state();
        let current = state.sequence.get(&sub.tenant_id).copied().unwrap_or(0);
        if last_sequence > current {
            return None;
        }
        if last_sequence == current {
            return Some(Vec::new());
        }
        let ring = state.rings.get(&sub.tenant_id);
        let oldest = ring
            .and_then(|r| r.front())
            .and_then(|(env, _)| env.get("sequence").and_then(Value::as_u64))
            .unwrap_or(current + 1);
        if last_sequence + 1 < oldest {
            return None;
        }
        Some(
            ring.into_iter()
                .flatten()
                .filter(|(env, account)| {
                    env.get("sequence")
                        .and_then(Value::as_u64)
                        .is_some_and(|s| s > last_sequence)
                        && filter.wants(env, account.as_deref())
                })
                .map(|(env, _)| env.clone())
                .collect(),
        )
    }

    /// Returns the last sequence number of `tenant_id` (0 before any).
    pub fn current_sequence(&self, tenant_id: &str) -> u64 {
        self.state().sequence.get(tenant_id).copied().unwrap_or(0)
    }
}

impl EventPublisher for UserStreamHub {
    /// Publishes `payload` as `event_type` on `channel` to every matching
    /// subscriber of `tenant_id` and retains it for replay.
    fn publish(
        &self,
        tenant_id: &str,
        event_type: &str,
        channel: &str,
        payload: &Value,
        account_id: Option<&str>,
    ) {
        let mut state = self.state();
        let sequence = state.sequence.get(tenant_id).copied().unwrap_or(0) + 1;
        state.sequence.insert(tenant_id.to_owned(), sequence);
        let envelope = self.build(event_type, Some(channel), payload, sequence);
        let retention = self.retention;
        let ring = state.rings.entry(tenant_id.to_owned()).or_default();
        ring.push_back((envelope.clone(), account_id.map(str::to_owned)));
        while ring.len() > retention {
            ring.pop_front();
        }
        state.subscribers.retain(|sub| {
            if sub.tenant_id != tenant_id {
                return true;
            }
            let wants = sub
                .filter
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .wants(&envelope, account_id);
            // A closed receiver means the connection is gone.
            !wants || sub.sender.send(envelope.clone()).is_ok()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_execution_core::memory::ManualClock;

    /// Returns a hub with a retention of `retention`.
    fn hub(retention: usize) -> UserStreamHub {
        UserStreamHub::new(Arc::new(ManualClock::new(1_000)), retention)
    }

    /// Checks tenant isolation, sequencing and channel/account filters.
    #[test]
    fn filters_and_sequences_per_tenant() {
        let hub = hub(10);
        let mut a = hub.subscribe("tenant-a");
        let mut b = hub.subscribe("tenant-b");
        a.set_filter(Filter {
            channels: BTreeSet::from(["orders".to_owned()]),
            account_id: Some("acct-1".into()),
        });
        hub.publish(
            "tenant-a",
            "order.updated",
            "orders",
            &json!({}),
            Some("acct-1"),
        );
        hub.publish(
            "tenant-a",
            "order.updated",
            "orders",
            &json!({}),
            Some("acct-2"),
        );
        hub.publish(
            "tenant-a",
            "fill.created",
            "fills",
            &json!({}),
            Some("acct-1"),
        );
        hub.publish("tenant-a", "risk.kill_switch", "risk", &json!({}), None);
        let got: Vec<u64> = std::iter::from_fn(|| a.receiver.try_recv().ok())
            .map(|e| e["sequence"].as_u64().unwrap())
            .collect();
        assert_eq!(got, [1, 4]);
        assert!(b.receiver.try_recv().is_err());
        assert_eq!(hub.current_sequence("tenant-a"), 4);
        assert_eq!(hub.current_sequence("tenant-b"), 0);
    }

    /// Checks replay, the restart case and the replay window.
    #[test]
    fn replays_or_requires_a_snapshot() {
        let hub = hub(2);
        let sub = hub.subscribe("t");
        for _ in 0..3 {
            hub.publish("t", "order.updated", "orders", &json!({}), None);
        }
        assert_eq!(hub.replay(&sub, 3).unwrap().len(), 0);
        assert_eq!(hub.replay(&sub, 2).unwrap().len(), 1);
        assert_eq!(hub.replay(&sub, 1).unwrap().len(), 2);
        assert!(hub.replay(&sub, 0).is_none());
        assert!(hub.replay(&sub, 9).is_none());
        hub.unsubscribe(sub.id);
    }
}
