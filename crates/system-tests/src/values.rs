// SPDX-License-Identifier: AGPL-3.0-only
//! Value helpers shared by the test cases: decimals, keys and polling.

use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

use rust_decimal::Decimal;
use serde_json::Value;

/// Returns `value` parsed from a JSON decimal string or number.
///
/// # Panics
///
/// Panics when `value` is not a decimal.
pub fn decimal(value: &Value) -> Decimal {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        other => panic!("not a decimal: {other}"),
    };
    Decimal::from_str(&text)
        .or_else(|_| Decimal::from_scientific(&text))
        .unwrap_or_else(|err| panic!("not a decimal: {text} ({err})"))
}

/// Returns the decimal literal `text`.
///
/// # Panics
///
/// Panics when `text` is not a decimal literal.
pub fn dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap_or_else(|err| panic!("not a decimal literal: {text} ({err})"))
}

/// Returns `value` rounded half-to-even to `places` decimals and shown with
/// exactly that many, like Python's `Decimal.quantize`.
pub fn quantize(value: Decimal, places: u32) -> Decimal {
    let mut rounded = value.round_dp(places);
    rounded.rescale(places);
    rounded
}

/// Returns a random UUID string (idempotency keys and signal ids).
pub fn new_key() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Polls `predicate` every 0.25 seconds until it holds or `timeout` passes,
/// returning whether it held.
pub fn wait_for(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        thread::sleep(Duration::from_millis(250));
    }
    false
}

/// Returns the array at `value`.
///
/// # Panics
///
/// Panics when `value` is not an array.
pub fn array(value: &Value) -> &Vec<Value> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("not an array: {value}"))
}

/// Returns the string at `value`.
///
/// # Panics
///
/// Panics when `value` is not a string.
pub fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("not a string: {value}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Checks quantize against Python's half-even `Decimal.quantize`.
    #[test]
    fn quantize_rounds_half_even_with_fixed_places() {
        assert_eq!(quantize(dec("65432"), 1).to_string(), "65432.0");
        assert_eq!(quantize(dec("1.25"), 1).to_string(), "1.2");
        assert_eq!(quantize(dec("1.35"), 1).to_string(), "1.4");
        assert_eq!(quantize(dec("100.005"), 2).to_string(), "100.00");
    }

    /// Checks that wire strings and numbers both parse.
    #[test]
    fn parses_wire_decimals() {
        assert_eq!(decimal(&json!("3000000")), dec("3000000"));
        assert_eq!(decimal(&json!(0.5)), dec("0.5"));
    }
}
