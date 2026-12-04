// SPDX-License-Identifier: AGPL-3.0-only
//! Identifier and hashing helpers.
//!
//! [`canonical_json`] reproduces Python's
//! `json.dumps(payload, sort_keys=True, separators=(",", ":"),
//! ensure_ascii=False)` byte for byte, so hashes over it (audit chain,
//! consent and arming scopes, idempotency body hashes, preview tokens)
//! agree across both implementations.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Process-wide UUIDv7 state: `(last_ms, seq)` of the last id generated.
static UUID7_STATE: Mutex<(i64, u16)> = Mutex::new((0, 0));

/// Generates a monotonic RFC 9562 UUIDv7 at `now_ms`, or at the system
/// time when `None`.
///
/// Ids sort in generation order within the process even when the clock
/// stalls or steps back: the timestamp then stays at the last one used and
/// the 12-bit counter increments; when it wraps the timestamp advances by
/// one millisecond (RFC 9562 method 1).
pub fn uuid7(now_ms: Option<i64>) -> String {
    let mut random = [0_u8; 10];
    // A failing OS RNG leaves zeros; ordering and uniqueness within the
    // process still come from the timestamp and counter.
    let _ = getrandom::fill(&mut random);
    let (ms, seq) = {
        let mut state = UUID7_STATE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let wall = now_ms.unwrap_or_else(system_now_ms);
        let mut ms = wall;
        if ms <= state.0 {
            ms = state.0;
            state.1 = (state.1 + 1) & 0x0FFF;
            if state.1 == 0 {
                ms += 1;
            }
        } else {
            state.1 = u16::from_be_bytes([random[0], random[1]]) & 0x03FF;
        }
        state.0 = ms;
        (ms, state.1)
    };
    let rand_b = u64::from_be_bytes([
        random[2], random[3], random[4], random[5], random[6], random[7], random[8], random[9],
    ]) & ((1_u64 << 62) - 1);
    let ms_bits = u128::from(u64::try_from(ms).unwrap_or(0) & ((1_u64 << 48) - 1));
    let value: u128 = (ms_bits << 80)
        | (0x7_u128 << 76)
        | (u128::from(seq) << 64)
        | (0b10_u128 << 62)
        | u128::from(rand_b);
    let hex = format!("{value:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Returns the system time in UTC epoch milliseconds.
pub fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Serializes `payload` deterministically: sorted keys, compact
/// separators, non-ASCII kept as is (Python `ids.canonical_json`).
pub fn canonical_json(payload: &Value) -> String {
    let mut out = String::new();
    write_canonical(payload, &mut out);
    out
}

/// Appends the canonical form of `value` to `out`.
fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(key, out);
                out.push(':');
                write_canonical(&map[key], out);
            }
            out.push('}');
        }
    }
}

/// Appends `text` as a JSON string escaped like Python's `json` module
/// with `ensure_ascii=False` to `out`.
fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Returns the lowercase hex SHA-256 of the UTF-8 bytes of `text`.
pub fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Builds a deterministic id: `<prefix>_` plus the first 16 hex digits of
/// the SHA-256 of `parts` joined with `|`.
pub fn stable_id(prefix: &str, parts: &[&str]) -> String {
    let digest = sha256_hex(&parts.join("|"));
    format!("{prefix}_{}", &digest[..16])
}

/// Derives a venue-safe client order id (at most 31 characters) from
/// `intent_id`: `j` plus the first 30 characters of the id without dashes.
pub fn client_order_id(intent_id: &str) -> String {
    let compact: String = intent_id.chars().filter(|c| *c != '-').take(30).collect();
    format!("j{compact}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Sorts keys, compacts separators and keeps non-ASCII text.
    #[test]
    fn canonical_json_matches_python() {
        let value = json!({"b": 1, "a": [true, null, "x\"y"], "é": "台積電\n\u{1}"});
        assert_eq!(
            canonical_json(&value),
            "{\"a\":[true,null,\"x\\\"y\"],\"b\":1,\"é\":\"台積電\\n\\u0001\"}"
        );
    }

    /// Hashes and derives ids like Python (vectors from `ids.py`).
    #[test]
    fn hashes_and_ids() {
        assert_eq!(
            sha256_hex(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(stable_id("pos", &["a", "b", "PAPER"]).len(), 20);
        assert_eq!(
            client_order_id("0193f0a0-1234-7abc-8def-0123456789ab"),
            "j0193f0a012347abc8def0123456789"
        );
    }

    /// Generates sortable v7 ids even when the clock steps back.
    #[test]
    fn uuid7_is_monotonic() {
        let first = uuid7(Some(1_700_000_000_000));
        let second = uuid7(Some(1_600_000_000_000));
        let third = uuid7(Some(1_700_000_000_000));
        assert!(first < second && second < third);
        assert_eq!(&first[14..15], "7");
        assert_eq!(first.len(), 36);
    }
}
