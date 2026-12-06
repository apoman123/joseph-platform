// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Structural JSON patches between study results a client already holds: a
//! port of the Python service's `scripts/delta.py`.
//!
//! A live chart refreshes every study every few seconds, while usually only
//! the provisional bar's points and a few drawings change. A batch study
//! that names the etag of the result the client holds (`base_etag`) gets a
//! patch against that result instead of the whole result. Patch nodes are
//! exactly one of:
//!
//! ```text
//! {"$v": value}                       replace with value
//! {"$o": {key: node}, "$d": [key]}    patch or add keys, delete keys
//! {"$l": length, "$p": {"i": node}}   resize a list, patch or add items
//! ```
//!
//! An empty object is an unchanged result. Values compare as JSON: `true`
//! differs from `1` and `1` from `1.0`, while floats compare by value.
//! Deleted keys are sorted. `apply(base, diff(base, new))` is `new`.

use super::cache::Lru;
use serde_json::{Map, Number, Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, PoisonError};

/// Changed share of a list's shared items above which it is replaced.
const REPLACE_ABOVE: f64 = 0.5;
/// Lists of at most this many shared items are always patched by item.
const PATCH_SHORT: usize = 8;

/// Names an encoded result by content: the first 32 hex digits of its
/// SHA-256 (Python `delta.etag`).
pub fn etag(encoded: &[u8]) -> String {
    let digest = Sha256::digest(encoded);
    digest
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Returns whether JSON number `number` is a float (Python `json.loads`
/// makes a float of any number written with `.`, `e` or `E`).
fn is_float(number: &Number) -> bool {
    number.as_str().contains(['.', 'e', 'E'])
}

/// Returns whether two JSON numbers are the same: both integers of equal
/// value or both floats of equal value.
fn same_number(left: &Number, right: &Number) -> bool {
    match (is_float(left), is_float(right)) {
        (true, true) => left.as_f64() == right.as_f64(),
        (false, false) => match (left.as_i64(), right.as_i64()) {
            (Some(a), Some(b)) => a == b,
            _ => match (left.as_u64(), right.as_u64()) {
                (Some(a), Some(b)) => a == b,
                _ => left.as_str() == right.as_str(),
            },
        },
        _ => false,
    }
}

/// Returns whether `left` and `right` are equal as JSON, with the types of
/// all their parts (Python `delta.same`).
pub fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => same_number(a, b),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| same(value, other)))
        }
        _ => false,
    }
}

/// Describes how to turn `old`, the value the client holds, into `new`
/// (Python `delta.diff`); empty only when they are the same JSON.
pub fn diff(old: &Value, new: &Value) -> Map<String, Value> {
    node(old, new).unwrap_or_default()
}

/// Returns `{"$v": value}`.
fn replace(value: &Value) -> Map<String, Value> {
    let mut node = Map::new();
    node.insert("$v".into(), value.clone());
    node
}

/// Builds the patch node of `old` and `new`; None when they are the same.
fn node(old: &Value, new: &Value) -> Option<Map<String, Value>> {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => {
            let mut changes = Map::new();
            for (key, value) in new {
                match old.get(key) {
                    None => {
                        changes.insert(key.clone(), Value::Object(replace(value)));
                    }
                    Some(held) => {
                        if let Some(child) = node(held, value) {
                            changes.insert(key.clone(), Value::Object(child));
                        }
                    }
                }
            }
            let mut removed: Vec<&String> =
                old.keys().filter(|key| !new.contains_key(*key)).collect();
            removed.sort();
            if changes.is_empty() && removed.is_empty() {
                return None;
            }
            let mut patch = Map::new();
            patch.insert("$o".into(), Value::Object(changes));
            if !removed.is_empty() {
                patch.insert("$d".into(), json!(removed));
            }
            Some(patch)
        }
        (Value::Array(old), Value::Array(new)) => {
            let shared = old.len().min(new.len());
            let changed: Vec<usize> = (0..shared)
                .filter(|index| !same(&old[*index], &new[*index]))
                .collect();
            if shared > PATCH_SHORT && changed.len() as f64 > shared as f64 * REPLACE_ABOVE {
                return Some(replace(&Value::Array(new.clone())));
            }
            if changed.is_empty() && old.len() == new.len() {
                return None;
            }
            let mut items = Map::new();
            for index in changed {
                if let Some(child) = node(&old[index], &new[index]) {
                    items.insert(index.to_string(), Value::Object(child));
                }
            }
            for (index, value) in new.iter().enumerate().skip(shared) {
                items.insert(index.to_string(), Value::Object(replace(value)));
            }
            let mut patch = Map::new();
            patch.insert("$l".into(), json!(new.len()));
            patch.insert("$p".into(), Value::Object(items));
            Some(patch)
        }
        _ => (!same(old, new)).then(|| replace(new)),
    }
}

/// Applies `patch` to `base` without changing it (Python `delta.apply`).
///
/// # Errors
///
/// Returns why the patch does not fit `base`.
pub fn apply(base: &Value, patch: &Map<String, Value>) -> Result<Value, String> {
    const UNFIT: &str = "patch does not fit its base";
    if patch.is_empty() {
        return Ok(base.clone());
    }
    if let Some(value) = patch.get("$v") {
        return Ok(value.clone());
    }
    let child = |value: &Value| value.as_object().cloned().ok_or_else(|| UNFIT.to_owned());
    match (patch.get("$o"), patch.get("$l"), base) {
        (Some(Value::Object(changes)), _, Value::Object(held)) => {
            let removed: Vec<&str> = patch
                .get("$d")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let mut value: Map<String, Value> = held
                .iter()
                .filter(|(key, _)| !removed.contains(&key.as_str()))
                .map(|(key, item)| (key.clone(), item.clone()))
                .collect();
            for (key, node) in changes {
                let current = held.get(key).unwrap_or(&Value::Null);
                value.insert(key.clone(), apply(current, &child(node)?)?);
            }
            Ok(Value::Object(value))
        }
        (_, Some(length), Value::Array(held)) => {
            let length = length.as_u64().ok_or(UNFIT)? as usize;
            let mut items: Vec<Value> = held.iter().take(length).cloned().collect();
            items.resize(length, Value::Null);
            for (index, node) in patch.get("$p").and_then(Value::as_object).ok_or(UNFIT)? {
                let position: usize = index.parse().map_err(|_| UNFIT.to_owned())?;
                let current = held.get(position).unwrap_or(&Value::Null);
                *items.get_mut(position).ok_or(UNFIT)? = apply(current, &child(node)?)?;
            }
            Ok(Value::Array(items))
        }
        _ => Err(UNFIT.to_owned()),
    }
}

/// Formats `value` as Python's `repr(float)`: the shortest round-trip
/// digits, in positional notation for decimal exponents from -4 through
/// 15 and as `d.ddde±XX` otherwise.
pub fn python_float_repr(value: f64) -> String {
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa),
    };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    if (-4..16).contains(&exponent) {
        if exponent < 0 {
            let zeros = "0".repeat((-exponent - 1) as usize);
            return format!("{sign}0.{zeros}{digits}");
        }
        let whole = exponent as usize + 1;
        if digits.len() <= whole {
            let zeros = "0".repeat(whole - digits.len());
            return format!("{sign}{digits}{zeros}.0");
        }
        return format!("{sign}{}.{}", &digits[..whole], &digits[whole..]);
    }
    let fraction = if digits.len() > 1 {
        format!(".{}", &digits[1..])
    } else {
        String::new()
    };
    let exponent_sign = if exponent < 0 { '-' } else { '+' };
    format!(
        "{sign}{}{fraction}e{exponent_sign}{:02}",
        &digits[..1],
        exponent.abs()
    )
}

/// Returns the length of `text` as Python's `json.dumps` writes it with
/// `ensure_ascii`: quotes, escapes and `\uXXXX` for non-ASCII characters.
fn python_string_len(text: &str) -> usize {
    2 + text
        .chars()
        .map(|character| match character {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            character if (character as u32) < 0x20 => 6,
            character if character.is_ascii() => 1,
            character if (character as u32) < 0x1_0000 => 6,
            _ => 12,
        })
        .sum::<usize>()
}

/// Returns the length of `value` as Python's
/// `json.dumps(value, separators=(",", ":"))` writes it, which the Python
/// service compares with the result's size to choose a patch.
pub fn python_dumps_len(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(number) if is_float(number) => {
            python_float_repr(number.as_f64().unwrap_or(0.0)).len()
        }
        Value::Number(number) => number
            .as_str()
            .parse::<i128>()
            .map_or(number.as_str().len(), |integer| integer.to_string().len()),
        Value::String(text) => python_string_len(text),
        Value::Array(items) => {
            2 + items.iter().map(python_dumps_len).sum::<usize>() + items.len().saturating_sub(1)
        }
        Value::Object(map) => {
            2 + map
                .iter()
                .map(|(key, item)| python_string_len(key) + 1 + python_dumps_len(item))
                .sum::<usize>()
                + map.len().saturating_sub(1)
        }
    }
}

/// Encoded results by `(tenant, etag)`.
type Results = Lru<(String, String), Arc<[u8]>>;

/// Recently delivered results by tenant and etag, bounded by bytes and
/// count (Python `delta.Delivered`): encoded JSON in an LRU.
pub struct Delivered {
    /// Encoded-byte budget.
    max_bytes: usize,
    /// Most results.
    max_entries: usize,
    /// Results by `(tenant, etag)`.
    entries: Mutex<Results>,
}

impl Default for Delivered {
    /// Returns the Python defaults: 128 MB and 2,048 results.
    fn default() -> Self {
        Self::new(128_000_000, 2_048)
    }
}

impl Delivered {
    /// Returns an empty store of at most `max_bytes` and `max_entries`.
    ///
    /// # Panics
    ///
    /// Unless both bounds are positive.
    pub fn new(max_bytes: usize, max_entries: usize) -> Self {
        assert!(
            max_bytes > 0 && max_entries > 0,
            "delivered result bounds must be positive"
        );
        Self {
            max_bytes,
            max_entries,
            entries: Mutex::new(Lru::default()),
        }
    }

    /// Returns the result `tenant_id` was sent as `tag`; other tenants'
    /// results are invisible.
    pub fn get(&self, tenant_id: &str, tag: &str) -> Option<Arc<[u8]>> {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(tenant_id.to_owned(), tag.to_owned()))
            .cloned()
    }

    /// Remembers `encoded`, sent to `tenant_id` as `tag`.
    pub fn put(&self, tenant_id: &str, tag: &str, encoded: Arc<[u8]>) {
        let key = (tenant_id.to_owned(), tag.to_owned());
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.remove(&key);
        if encoded.len() > self.max_bytes {
            return;
        }
        let size = encoded.len();
        entries.insert(key, encoded, size);
        while entries.bytes() > self.max_bytes || entries.len() > self.max_entries {
            entries.pop_oldest();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small deterministic generator (xorshift).
    struct Random(u64);

    impl Random {
        /// Returns a number below `bound`.
        fn below(&mut self, bound: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % bound
        }

        /// Returns a random JSON value nested at most `depth` deep.
        fn value(&mut self, depth: u32) -> Value {
            let roll = self.below(100);
            if depth == 0 || roll < 30 {
                return [
                    Value::Null,
                    json!(true),
                    json!(1),
                    json!(2.5),
                    json!(-0.0),
                    json!(1.0),
                    json!("a"),
                    json!("é"),
                ][self.below(8) as usize]
                    .clone();
            }
            if roll < 65 {
                let count = self.below(12);
                return Value::Array((0..count).map(|_| self.value(depth - 1)).collect());
            }
            let count = self.below(5);
            Value::Object(
                (0..count)
                    .map(|_| {
                        let key = ["a", "b", "c", "d", "$"][self.below(5) as usize];
                        (key.to_owned(), self.value(depth - 1))
                    })
                    .collect(),
            )
        }

        /// Returns `value` with a few parts changed.
        fn mutate(&mut self, value: &Value, depth: u32) -> Value {
            if depth == 0 || self.below(5) == 0 {
                return self.value(depth);
            }
            match value {
                Value::Array(items) => {
                    let mut items: Vec<Value> = items
                        .iter()
                        .map(|item| {
                            if self.below(10) < 3 {
                                self.mutate(item, depth - 1)
                            } else {
                                item.clone()
                            }
                        })
                        .collect();
                    if self.below(2) == 0 {
                        items.push(self.value(depth - 1));
                    } else if !items.is_empty() && self.below(3) == 0 {
                        items.pop();
                    }
                    Value::Array(items)
                }
                Value::Object(map) => {
                    let mut changed = Map::new();
                    for (key, item) in map {
                        if self.below(10) == 9 {
                            continue;
                        }
                        let item = if self.below(10) < 3 {
                            self.mutate(item, depth - 1)
                        } else {
                            item.clone()
                        };
                        changed.insert(key.clone(), item);
                    }
                    if self.below(5) < 2 {
                        let key = ["g", "h", "i"][self.below(3) as usize];
                        changed.insert(key.to_owned(), self.value(depth - 1));
                    }
                    Value::Object(changed)
                }
                _ => self.value(depth),
            }
        }
    }

    /// Patches rebuild the new value, with its types, for random values.
    #[test]
    fn patches_rebuild_random_values() {
        for seed in 1..400 {
            let mut random = Random(seed * 2_654_435_761);
            let old = random.value(4);
            let new = random.mutate(&old, 4);
            let patch = diff(&old, &new);
            let rebuilt = apply(&old, &patch).unwrap();
            assert!(same(&rebuilt, &new), "seed {seed}: {old} -> {new}");
            assert_eq!(patch.is_empty(), same(&old, &new), "seed {seed}");
        }
    }

    /// A changed last point and a new point patch two list items; a list
    /// whose items mostly changed is replaced (Python
    /// `test_appended_points_send_only_the_tail`).
    #[test]
    fn appended_points_send_only_the_tail() {
        let points: Vec<Value> = (0..5000)
            .map(|index| json!({"time_ms": index, "value": index}))
            .collect();
        let old = json!({"plots": [{"name": "EMA", "points": points}], "bars_count": 5000});
        let mut new = old.clone();
        new["plots"][0]["points"][4999]["value"] = json!(-1);
        new["plots"][0]["points"]
            .as_array_mut()
            .unwrap()
            .push(json!({"time_ms": 5000, "value": 5}));
        new["bars_count"] = json!(5001);
        assert_eq!(
            Value::Object(diff(&old, &new)),
            json!({"$o": {
                "plots": {"$l": 1, "$p": {"0": {"$o": {"points": {"$l": 5001, "$p": {
                    "4999": {"$o": {"value": {"$v": -1}}},
                    "5000": {"$v": {"time_ms": 5000, "value": 5}},
                }}}}}},
                "bars_count": {"$v": 5001},
            }})
        );
        let shifted =
            json!({"plots": [{"name": "EMA", "points": points[1..]}], "bars_count": 5000});
        assert_eq!(
            Value::Object(diff(&old, &shifted))["$o"]["plots"]["$p"]["0"],
            json!({"$o": {"points": {"$v": points[1..]}}})
        );
    }

    /// Values equal under Python's `==` but of another JSON type are sent.
    #[test]
    fn type_changes_are_patched() {
        for (old, new) in [
            (json!(1), json!(true)),
            (json!(0), json!(false)),
            (json!(1), json!(1.0)),
            (json!([1, 2]), json!([true, 2])),
            (json!({"a": 0}), json!({"a": false})),
        ] {
            let patch = diff(&old, &new);
            assert!(!patch.is_empty(), "{old} -> {new}");
            assert_eq!(apply(&old, &patch).unwrap().to_string(), new.to_string());
        }
        assert!(diff(&json!({"a": [0.0, 1e-5]}), &json!({"a": [-0.0, 0.00001]})).is_empty());
    }

    /// Deleted keys are sorted.
    #[test]
    fn deleted_keys_are_sorted() {
        let old = json!({"z": 1, "b": 2, "keep": 3, "a": 4});
        assert_eq!(
            Value::Object(diff(&old, &json!({"keep": 3}))),
            json!({"$o": {}, "$d": ["a", "b", "z"]})
        );
    }

    /// A list or object patch never applies to another kind of value.
    #[test]
    fn mismatched_patches_are_rejected() {
        let list = json!({"$l": 1, "$p": {}});
        assert!(apply(&json!(1), list.as_object().unwrap()).is_err());
        let object = json!({"$o": {}});
        assert!(apply(&json!([]), object.as_object().unwrap()).is_err());
        let outside = json!({"$l": 1, "$p": {"4": {"$v": 1}}});
        assert!(apply(&json!([]), outside.as_object().unwrap()).is_err());
    }

    /// Lengths and float spellings match Python's `json.dumps`.
    #[test]
    fn measures_like_python_json_dumps() {
        for (value, text) in [
            (1.0, "1.0"),
            (1.5, "1.5"),
            (-0.0, "-0.0"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (123_456_789_012_345.6, "123456789012345.6"),
            (2.5e-300, "2.5e-300"),
            (1e100, "1e+100"),
            (100.0, "100.0"),
        ] {
            assert_eq!(python_float_repr(value), text);
        }
        let value = json!({"a": [1, 2.5, null, true, false], "é": "x\"\n\u{1}😀", "n": 1e-5});
        // Python's len(json.dumps(value, separators=(",", ":"))): it writes
        // the key's accented letter as a six-character escape and the emoji
        // as a surrogate pair of them.
        assert_eq!(python_dumps_len(&value), 74);
    }

    /// Results are visible only to their tenant and evicted by size and
    /// count (Python `test_delivered_results_are_tenant_scoped_and_bounded`).
    #[test]
    fn delivered_results_are_tenant_scoped_and_bounded() {
        let store = Delivered::new(10, 2);
        let bytes = |text: &str| -> Arc<[u8]> { text.as_bytes().into() };
        store.put("a", "x", bytes("12345"));
        assert_eq!(store.get("a", "x").as_deref(), Some(&b"12345"[..]));
        assert!(store.get("b", "x").is_none());
        store.put("a", "y", bytes("123456"));
        assert!(store.get("a", "x").is_none());
        store.put("a", "z", bytes("1"));
        store.put("a", "w", bytes("1"));
        assert!(store.get("a", "y").is_none());
        store.put("a", "big", bytes("xxxxxxxxxxx"));
        assert!(store.get("a", "big").is_none());
        assert_eq!(etag(b"{}"), etag(b"{}"));
        assert_eq!(etag(b"{}").len(), 32);
    }
}
