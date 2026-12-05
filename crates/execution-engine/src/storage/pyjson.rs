// SPDX-License-Identifier: AGPL-3.0-only
//! JSON text in the format of Python's `json.dumps` with default options.
//!
//! The Python service stores JSON columns with `json.dumps(value)`: `", "`
//! and `": "` separators and `ensure_ascii` escapes. Writing the same text
//! keeps rows byte-comparable across the two services (object keys are
//! sorted, which equals `sort_keys=True` and is what the audit payload
//! column uses; other columns differ from Python only in key order).

use serde_json::Value;
use std::fmt::Write as _;

/// Returns `value` as `json.dumps(value, sort_keys=True)` would print it.
pub fn dumps(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    out
}

/// Appends `value` to `out`.
fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => write_string(out, text),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_string(out, key);
                out.push_str(": ");
                write_value(out, &map[key]);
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
        assert_eq!(dumps(&json!(["PAPER", "SHADOW"])), r#"["PAPER", "SHADOW"]"#);
        assert_eq!(dumps(&json!([])), "[]");
    }
}
