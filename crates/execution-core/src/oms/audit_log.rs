// SPDX-License-Identifier: AGPL-3.0-only
//! Audit writer that appends records in the caller's unit of work, and the
//! request trace id it stamps on them.
//!
//! Ports Python `audit/service.py` and `domain/tracing.py`; the trace id is
//! a thread-local here, the synchronous analogue of Python's `ContextVar`.

use std::cell::RefCell;
use std::sync::Arc;

use serde_json::{Map, Value};

use crate::domain::audit::{AuditEvent, ChainFields, chain_hash, scrub, verify_chain};
use crate::ports::{Clock, IdGenerator, UnitOfWork};

/// Trace id reported when none is bound.
pub const NO_TRACE: &str = "no-trace";

thread_local! {
    /// Trace id bound to the current thread.
    static TRACE_ID: RefCell<String> = RefCell::new(NO_TRACE.to_owned());
}

/// Returns the trace id bound to the current thread, or `no-trace`.
pub fn current_trace_id() -> String {
    TRACE_ID.with(|id| id.borrow().clone())
}

/// Restores the previous trace id when dropped.
#[derive(Debug)]
pub struct TraceGuard {
    /// Trace id bound before this guard.
    previous: String,
}

impl Drop for TraceGuard {
    /// Restores the previous trace id.
    fn drop(&mut self) {
        let previous = std::mem::take(&mut self.previous);
        TRACE_ID.with(|id| *id.borrow_mut() = previous);
    }
}

/// Binds `trace_id` to the current thread until the guard drops.
pub fn bind_trace_id(trace_id: &str) -> TraceGuard {
    let previous =
        TRACE_ID.with(|id| std::mem::replace(&mut *id.borrow_mut(), trace_id.to_owned()));
    TraceGuard { previous }
}

/// One record to append.
#[derive(Debug, Clone, Copy)]
pub struct AuditEntry<'a> {
    /// Tenant whose chain the record extends.
    pub tenant_id: &'a str,
    /// Who acted, such as `user:<id>` or `system:oms`.
    pub actor: &'a str,
    /// Dotted action name, such as `order.submitted`.
    pub action: &'a str,
    /// Kind of the audited entity.
    pub entity_type: &'a str,
    /// Id of the audited entity.
    pub entity_id: &'a str,
    /// Related account, if any.
    pub account_id: Option<&'a str>,
}

/// Audit writer: each record extends its tenant's hash chain in the same
/// transaction as the change it audits.
#[derive(Clone)]
pub struct AuditLog {
    /// Source of record timestamps.
    clock: Arc<dyn Clock>,
    /// Generator of record ids.
    ids: Arc<dyn IdGenerator>,
}

impl std::fmt::Debug for AuditLog {
    /// Writes the type name only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuditLog").finish_non_exhaustive()
    }
}

impl AuditLog {
    /// Returns a log stamping records with `clock` and `ids`.
    pub fn new(clock: Arc<dyn Clock>, ids: Arc<dyn IdGenerator>) -> Self {
        Self { clock, ids }
    }

    /// Appends `entry` with `payload` (secret-like values redacted before
    /// hashing) to its tenant's chain in `uow`; returns the record.
    pub fn record(
        &self,
        uow: &mut dyn UnitOfWork,
        entry: AuditEntry<'_>,
        payload: Map<String, Value>,
    ) -> AuditEvent {
        let now = self.clock.now_ms();
        let event_id = self.ids.new_id();
        let clean = Value::Object(scrub(&payload));
        let prev = uow.audit().last_hash(entry.tenant_id);
        let hash = chain_hash(&ChainFields {
            prev_hash: &prev,
            event_id: &event_id,
            tenant_id: entry.tenant_id,
            actor: entry.actor,
            action: entry.action,
            entity_type: entry.entity_type,
            entity_id: entry.entity_id,
            ts_ms: now,
            payload: &clean,
        });
        let event = AuditEvent {
            event_id,
            tenant_id: entry.tenant_id.to_owned(),
            actor: entry.actor.to_owned(),
            action: entry.action.to_owned(),
            entity_type: entry.entity_type.to_owned(),
            entity_id: entry.entity_id.to_owned(),
            trace_id: current_trace_id(),
            ts_ms: now,
            payload: clean,
            prev_hash: prev,
            hash,
            account_id: entry.account_id.map(str::to_owned),
        };
        uow.audit().append(event.clone());
        event
    }

    /// Verifies the whole chain of `tenant_id` in `uow`.
    pub fn verify(uow: &mut dyn UnitOfWork, tenant_id: &str) -> bool {
        verify_chain(&uow.audit().chain(tenant_id))
    }
}

/// Builds a JSON object from `pairs`.
pub fn payload<const N: usize>(pairs: [(&str, Value); N]) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}
