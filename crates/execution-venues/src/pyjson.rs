// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Python-compatible JSON text and value accessors.
//!
//! Venue signatures cover the exact request body, and the Python adapters
//! build bodies with `json.dumps` (insertion order, `ensure_ascii`, either
//! compact `(",", ":")` or default `(", ", ": ")` separators). [`Json`]
//! keeps insertion order and writes the same bytes. The accessors read
//! parsed venue answers (`serde_json::Value`, exact numbers) with Python's
//! `str()`, `int()` and truthiness rules, which the adapters rely on.

use std::fmt::Write as _;

use joseph_execution_core::ports::PortResult;
use serde_json::Value;

use crate::errors;

/// An ordered JSON value written like Python's `json.dumps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Json {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A string.
    Str(String),
    /// An array.
    Arr(Vec<Json>),
    /// An object in insertion order.
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// Returns an object built from `pairs` in order.
    pub fn obj<K: Into<String>>(pairs: impl IntoIterator<Item = (K, Json)>) -> Self {
        Self::Obj(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    /// Returns a string value of `text`.
    pub fn str(text: impl Into<String>) -> Self {
        Self::Str(text.into())
    }

    /// Sets `key` to `value` like a Python dict assignment: an existing key
    /// keeps its position, a new key goes last. No-op on non-objects.
    pub fn set(&mut self, key: &str, value: Json) {
        if let Self::Obj(pairs) = self {
            if let Some(slot) = pairs.iter_mut().find(|(k, _)| k == key) {
                slot.1 = value;
            } else {
                pairs.push((key.to_owned(), value));
            }
        }
    }

    /// Returns `json.dumps(value, separators=(",", ":"))`.
    pub fn compact(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, ",", ":");
        out
    }

    /// Returns `json.dumps(value)` (default `", "` and `": "` separators).
    pub fn spaced(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, ", ", ": ");
        out
    }

    /// Appends the value to `out` with the `item` and `key` separators.
    fn write(&self, out: &mut String, item: &str, key: &str) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Str(text) => write_string(out, text),
            Self::Arr(items) => {
                out.push('[');
                for (i, value) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(item);
                    }
                    value.write(out, item, key);
                }
                out.push(']');
            }
            Self::Obj(pairs) => {
                out.push('{');
                for (i, (name, value)) in pairs.iter().enumerate() {
                    if i > 0 {
                        out.push_str(item);
                    }
                    write_string(out, name);
                    out.push_str(key);
                    value.write(out, item, key);
                }
                out.push('}');
            }
        }
    }
}

/// Appends `text` as a JSON string with Python's `ensure_ascii` escaping.
fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// Returns `value[key]` of an object, `None` for other values or a
/// missing key (Python `mapping.get(key)`).
pub fn get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(key))
}

/// Returns the first present, truthy value (Python `a or b or ...`), or
/// `None` when every value is falsy.
pub fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values.iter().flatten().find(|v| truthy(Some(v))).copied()
}

/// Python truthiness of an optional JSON value (`None`, `0`, `""`, `[]`,
/// `{}` and `false` are false).
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => !number_is_zero(&n.to_string()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Whether the JSON number `text` is zero (`0`, `-0.0`, `0e5` ...).
fn number_is_zero(text: &str) -> bool {
    let mantissa = text.split(['e', 'E']).next().unwrap_or(text);
    mantissa.chars().all(|c| matches!(c, '0' | '.' | '-' | '+'))
}

/// Returns Python's `str()` of an optional JSON value (`None` for a
/// missing value or `null`, `True`/`False` for booleans).
pub fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_owned(),
        Some(other) => py_text(other),
    }
}

/// Returns Python's `str()` of `value`.
fn py_text(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => py_repr(value),
    }
}

/// Returns Python's `repr()` of `value` (containers use it for members).
fn py_repr(value: &Value) -> String {
    match value {
        Value::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("'{k}': {}", py_repr(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
        Value::Number(n) => {
            let text = n.to_string();
            if text.contains(['.', 'e', 'E']) {
                format!("Decimal('{text}')")
            } else {
                text
            }
        }
        other => py_text(other),
    }
}

/// Returns the first `limit` characters of `text` (Python `text[:limit]`).
pub fn head(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Returns Python's `int()` of a JSON value: integers, truncated
/// decimals, booleans and base-10 integer strings; `None` where Python
/// raises (`null`, other strings, containers).
pub fn py_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return Some(i);
            }
            let text = n.to_string();
            let parsed = rust_decimal::Decimal::from_str_exact(&text)
                .or_else(|_| rust_decimal::Decimal::from_scientific(&text))
                .ok()?;
            i64::try_from(parsed.trunc()).ok()
        }
        Value::String(s) => {
            let cleaned: String = s.trim().replace('_', "");
            if cleaned.is_empty() || s.trim().starts_with('_') {
                return None;
            }
            cleaned.parse::<i64>().ok()
        }
        _ => None,
    }
}

/// Returns `int(value or 0)`: falsy values count as zero, unreadable
/// values as `None`.
pub fn int_or_zero(value: Option<&Value>) -> Option<i64> {
    if truthy(value) {
        py_int(value)
    } else {
        Some(0)
    }
}

/// Returns `value[key]` (Python `mapping[key]`).
///
/// # Errors
///
/// `INTERNAL` naming `venue` when `value` is not an object or lacks `key`
/// (Python raises `KeyError`).
pub fn require<'a>(value: &'a Value, key: &str, venue: &str) -> PortResult<&'a Value> {
    get(value, key).ok_or_else(|| errors::bad_payload(venue, &format!("missing {key}")))
}

/// Returns the members of the array `value`.
///
/// # Errors
///
/// `INTERNAL` naming `venue` for anything but an array.
pub fn items<'a>(value: &'a Value, venue: &str) -> PortResult<&'a [Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| errors::bad_payload(venue, "expected a list"))
}

/// Returns the members of `value or []` (`null`, `false`, `0`, `""` and
/// `{}` give nothing).
///
/// # Errors
///
/// `INTERNAL` naming `venue` for a truthy non-array.
pub fn items_or_empty<'a>(value: Option<&'a Value>, venue: &str) -> PortResult<&'a [Value]> {
    match value {
        Some(v) if truthy(Some(v)) => items(v, venue),
        _ => Ok(&[]),
    }
}

/// Returns `int(value)`.
///
/// # Errors
///
/// `INTERNAL` naming `venue` where Python raises.
pub fn int_value(value: Option<&Value>, venue: &str) -> PortResult<i64> {
    py_int(value).ok_or_else(|| errors::bad_payload(venue, "expected an integer"))
}

/// Returns `int(value or 0)`.
///
/// # Errors
///
/// `INTERNAL` naming `venue` where Python raises.
pub fn int_or_zero_value(value: Option<&Value>, venue: &str) -> PortResult<i64> {
    int_or_zero(value).ok_or_else(|| errors::bad_payload(venue, "expected an integer"))
}

/// Returns `int(mapping.get(key, default))`: a missing `key` gives
/// `default`.
///
/// # Errors
///
/// `INTERNAL` naming `venue` where Python raises (e.g. `null`).
pub fn int_field(value: &Value, key: &str, default: i64, venue: &str) -> PortResult<i64> {
    match get(value, key) {
        None => Ok(default),
        present => int_value(present, venue),
    }
}

/// Returns `str(mapping.get(key, default))`: a missing `key` gives
/// `default`.
pub fn str_field(value: &Value, key: &str, default: &str) -> String {
    match get(value, key) {
        None => default.to_owned(),
        present => py_str(present),
    }
}

/// Whether `value` is a JSON object (Python `isinstance(x, Mapping)`).
pub fn is_mapping(value: &Value) -> bool {
    value.is_object()
}

/// Returns `value or ""` as text, then `None` when empty (Python
/// `str(x or "") or None`).
pub fn text_or_none(value: Option<&Value>) -> Option<String> {
    if truthy(value) {
        let text = py_str(value);
        (!text.is_empty()).then_some(text)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Writes Python's `json.dumps` bytes in both separator styles.
    #[test]
    fn writes_like_json_dumps() {
        let body = Json::obj([
            ("symbol", Json::str("BTC_USDT")),
            ("side", Json::Int(1)),
            ("reduceOnly", Json::Bool(true)),
            ("ids", Json::Arr(vec![Json::Int(0), Json::Null])),
            ("note", Json::str("é\"\n\u{7f}😀")),
        ]);
        assert_eq!(
            body.compact(),
            r#"{"symbol":"BTC_USDT","side":1,"reduceOnly":true,"ids":[0,null],"note":"\u00e9\"\n\u007f\ud83d\ude00"}"#
        );
        assert_eq!(
            Json::obj([("method", Json::str("ping"))]).spaced(),
            r#"{"method": "ping"}"#
        );
        let mut updated = body.clone();
        updated.set("side", Json::Int(3));
        updated.set("type", Json::Int(5));
        assert!(
            updated
                .compact()
                .starts_with(r#"{"symbol":"BTC_USDT","side":3,"#)
        );
        assert!(updated.compact().ends_with(r#""type":5}"#));
    }

    /// Reads values with Python's `str`, `int` and truthiness.
    #[test]
    fn reads_like_python() {
        let row = json!({"a": 0, "b": "12", "c": "x", "d": null, "e": true, "f": 1.5});
        assert_eq!(py_str(get(&row, "d")), "None");
        assert_eq!(py_str(get(&row, "missing")), "None");
        assert_eq!(py_str(get(&row, "e")), "True");
        assert_eq!(py_int(get(&row, "b")), Some(12));
        assert_eq!(py_int(get(&row, "c")), None);
        assert_eq!(py_int(get(&row, "f")), Some(1));
        assert!(!truthy(get(&row, "a")) && truthy(get(&row, "b")));
        assert_eq!(int_or_zero(get(&row, "d")), Some(0));
        assert_eq!(
            first_truthy(&[get(&row, "a"), get(&row, "b")]),
            get(&row, "b")
        );
        assert_eq!(head("héllo", 2), "hé");
        assert_eq!(py_str(Some(&json!([1, "a"]))), "[1, 'a']");
    }
}
