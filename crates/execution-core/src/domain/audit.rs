// SPDX-License-Identifier: AGPL-3.0-only
//! Append-only, hash-chained audit records.
//!
//! Each tenant has one chain: every record stores the hash of the tenant's
//! previous record, so editing, removing or reordering a stored record
//! breaks [`verify_chain`]. The hash construction is byte-identical to
//! Python's `domain.audit.chain_hash`, so chains written by either
//! implementation verify in both.

use serde_json::{Map, Value, json};

use crate::ids;

/// `prev_hash` of a tenant's first record (64 zeros).
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Case-insensitive key substrings whose values are redacted before a
/// record is hashed and stored.
pub const SECRET_KEYS: &[&str] = &[
    "secret",
    "password",
    "private_key",
    "api_key",
    "token",
    "seed",
    "mnemonic",
    "passphrase",
    "signature",
];

/// The hashed fields of one audit record.
#[derive(Debug, Clone, Copy)]
pub struct ChainFields<'a> {
    /// Hash of the tenant's previous record, or [`GENESIS_HASH`].
    pub prev_hash: &'a str,
    /// Record id.
    pub event_id: &'a str,
    /// Tenant whose chain the record extends.
    pub tenant_id: &'a str,
    /// Who acted.
    pub actor: &'a str,
    /// Dotted action name.
    pub action: &'a str,
    /// Kind of the audited entity.
    pub entity_type: &'a str,
    /// Id of the audited entity.
    pub entity_id: &'a str,
    /// Record time, UTC epoch milliseconds.
    pub ts_ms: i64,
    /// JSON payload.
    pub payload: &'a Value,
}

/// Computes the chained hash of `fields`: hex SHA-256 of `prev_hash`
/// followed by the canonical JSON of the other fields (trace id and account
/// id are not hashed).
pub fn chain_hash(fields: &ChainFields<'_>) -> String {
    let body = ids::canonical_json(&json!({
        "event_id": fields.event_id,
        "tenant_id": fields.tenant_id,
        "actor": fields.actor,
        "action": fields.action,
        "entity_type": fields.entity_type,
        "entity_id": fields.entity_id,
        "ts_ms": fields.ts_ms,
        "payload": fields.payload,
    }));
    ids::sha256_hex(&format!("{}{body}", fields.prev_hash))
}

/// Redacts credential-like values in `payload`: values under keys
/// containing a [`SECRET_KEYS`] marker become `"[REDACTED]"`; nested
/// objects are scrubbed recursively, list items are kept as they are.
pub fn scrub(payload: &Map<String, Value>) -> Map<String, Value> {
    payload
        .iter()
        .map(|(key, value)| {
            let lower = key.to_lowercase();
            let clean = if SECRET_KEYS.iter().any(|marker| lower.contains(marker)) {
                Value::String("[REDACTED]".to_owned())
            } else if let Value::Object(inner) = value {
                Value::Object(scrub(inner))
            } else {
                value.clone()
            };
            (key.clone(), clean)
        })
        .collect()
}

/// One immutable audit record.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditEvent {
    /// UUIDv7.
    pub event_id: String,
    /// Tenant whose chain holds the record.
    pub tenant_id: String,
    /// `user:<id>`, `service:<name>`, `system` or `system:<component>`.
    pub actor: String,
    /// Action such as `order.submitted`.
    pub action: String,
    /// Entity type such as `order`.
    pub entity_type: String,
    /// Entity id.
    pub entity_id: String,
    /// Request trace id (not hashed).
    pub trace_id: String,
    /// Record time, UTC epoch milliseconds.
    pub ts_ms: i64,
    /// JSON payload (never contains secrets).
    pub payload: Value,
    /// Hash of the tenant's previous record.
    pub prev_hash: String,
    /// This record's [`chain_hash`].
    pub hash: String,
    /// Related account, if any (not hashed).
    pub account_id: Option<String>,
}

impl AuditEvent {
    /// Recomputes the hash from the stored fields.
    pub fn recompute_hash(&self) -> String {
        chain_hash(&ChainFields {
            prev_hash: &self.prev_hash,
            event_id: &self.event_id,
            tenant_id: &self.tenant_id,
            actor: &self.actor,
            action: &self.action,
            entity_type: &self.entity_type,
            entity_id: &self.entity_id,
            ts_ms: self.ts_ms,
            payload: &self.payload,
        })
    }

    /// Serializes to the contract `AuditEvent`.
    pub fn to_contract(&self) -> Value {
        json!({
            "event_id": self.event_id,
            "tenant_id": self.tenant_id,
            "account_id": self.account_id,
            "actor": self.actor,
            "action": self.action,
            "entity_type": self.entity_type,
            "entity_id": self.entity_id,
            "trace_id": self.trace_id,
            "ts_ms": self.ts_ms,
            "payload": self.payload,
            "prev_hash": self.prev_hash,
            "hash": self.hash,
        })
    }
}

/// Verifies an ordered, complete tenant chain `events`: each record links
/// to its predecessor (the first to [`GENESIS_HASH`]) and its hash matches
/// its fields; an empty chain verifies.
pub fn verify_chain(events: &[AuditEvent]) -> bool {
    let mut previous = GENESIS_HASH.to_owned();
    for event in events {
        if event.prev_hash != previous || event.recompute_hash() != event.hash {
            return false;
        }
        previous.clone_from(&event.hash);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Redacts nested secret keys but keeps list items.
    #[test]
    fn scrubs_secrets() {
        let payload = json!({
            "api_key": "k",
            "nested": {"Passphrase": "p", "ok": 1},
            "list": [{"secret": "kept"}],
            "preview_token": "t",
        });
        let Value::Object(map) = payload else {
            unreachable!()
        };
        let clean = Value::Object(scrub(&map));
        assert_eq!(
            clean,
            json!({
                "api_key": "[REDACTED]",
                "nested": {"Passphrase": "[REDACTED]", "ok": 1},
                "list": [{"secret": "kept"}],
                "preview_token": "[REDACTED]",
            })
        );
    }
}
