// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! JSON text in the format of Python's `json.dumps(value, sort_keys=True)`.
//!
//! The Python Market service stores subscription bodies with the default
//! `", "` and `": "` separators and signs webhook bodies printed with
//! `separators=(",", ":")`; both use `ensure_ascii` escapes. Writing the same
//! text keeps rows byte-comparable across the two services and webhook
//! bodies identical. Numbers keep the text they were parsed from.

use serde_json::Value;
use std::fmt::Write as _;

/// Returns `value` as `json.dumps(value, sort_keys=True)` prints it.
pub fn dumps(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, ", ", ": ");
    out
}

/// Returns `value` as `json.dumps(value, sort_keys=True,
/// separators=(",", ":"))` prints it.
pub fn dumps_compact(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, ",", ":");
    out
}

/// Appends `value` to `out` with the item separator `items` and the key
/// separator `keys`.
fn write_value(out: &mut String, value: &Value, items: &str, keys: &str) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => write_string(out, text),
        Value::Array(values) => {
            out.push('[');
            for (index, item) in values.iter().enumerate() {
                if index > 0 {
                    out.push_str(items);
                }
                write_value(out, item, items, keys);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut names: Vec<&String> = map.keys().collect();
            names.sort();
            out.push('{');
            for (index, name) in names.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(items);
                }
                write_string(out, name);
                out.push_str(keys);
                write_value(out, &map[name], items, keys);
            }
            out.push('}');
        }
    }
}

/// Appends `text` as a JSON string with Python's `ensure_ascii` escapes.
fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    // Writing to a String cannot fail.
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Checks separators, key order and escapes against Python output.
    #[test]
    fn matches_python_json_dumps() {
        let value = json!({"b": [1, "x"], "a": {"z": null, "y": true}, "c": "é\n🙂\u{7f}"});
        assert_eq!(
            dumps(&value),
            "{\"a\": {\"y\": true, \"z\": null}, \"b\": [1, \"x\"], \"c\": \"\\u00e9\\n\\ud83d\\ude42\\u007f\"}"
        );
        assert_eq!(
            dumps_compact(&value),
            "{\"a\":{\"y\":true,\"z\":null},\"b\":[1,\"x\"],\"c\":\"\\u00e9\\n\\ud83d\\ude42\\u007f\"}"
        );
        assert_eq!(dumps(&json!(["t1", "s-1"])), r#"["t1", "s-1"]"#);
        let parsed: Value = serde_json::from_str(r#"{"x": 1.50}"#).unwrap();
        assert_eq!(dumps_compact(&parsed), r#"{"x":1.50}"#);
    }
}
