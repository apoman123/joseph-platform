// SPDX-License-Identifier: AGPL-3.0-only
//! Lenient JSON field readers matching the Python `from_contract` parsers.
//!
//! Python coerces with `str(...)`, `bool(...)` and `decimals.to_decimal`;
//! these helpers apply the same rules to `serde_json` values.

use rust_decimal::Decimal;
use serde_json::Value;

use crate::decimals;
use crate::error::{ErrorCode, ExecutionError};

/// Returns the `VALIDATION_FAILED` error of a missing or invalid `key`.
fn invalid(key: &str) -> ExecutionError {
    ExecutionError::new(
        ErrorCode::ValidationFailed,
        format!("invalid field '{key}'"),
    )
}

/// Applies Python truthiness to `value`.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Converts `value` (named `key` in errors) to text like Python `str()`
/// for strings, numbers and booleans.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` for null, arrays and objects.
pub fn string_field(value: &Value, key: &str) -> Result<String, ExecutionError> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => Ok(number.to_string()),
        Value::Bool(flag) => Ok(if *flag { "True" } else { "False" }.to_owned()),
        _ => Err(invalid(key)),
    }
}

/// Returns the optional text of `key` in `body`; null and absent are
/// `None`.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` for arrays and objects.
pub fn optional_string(body: &Value, key: &str) -> Result<Option<String>, ExecutionError> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => string_field(value, key).map(Some),
    }
}

/// Parses `value` (named `key`) as a decimal like `decimals.to_decimal`:
/// numbers and numeric strings, never booleans.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when it is not a finite decimal.
pub fn decimal_value(value: &Value, key: &str) -> Result<Decimal, ExecutionError> {
    match value {
        Value::String(text) => decimals::parse(text),
        Value::Number(number) => decimals::parse(&number.to_string()),
        _ => Err(invalid(key)),
    }
}

/// Parses the required decimal `key` of `body`.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when it is missing or not a decimal.
pub fn decimal_field(body: &Value, key: &str) -> Result<Decimal, ExecutionError> {
    body.get(key)
        .ok_or_else(|| invalid(key))
        .and_then(|value| decimal_value(value, key))
}

/// Parses the optional decimal `key` of `body`; null, absent and `""`
/// are `None`.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when a present value is not a decimal.
pub fn optional_decimal(body: &Value, key: &str) -> Result<Option<Decimal>, ExecutionError> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(value) => decimal_value(value, key).map(Some),
    }
}

/// Reads the required `key` of `body` with Python `bool()` truthiness.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when it is missing.
pub fn bool_field(body: &Value, key: &str) -> Result<bool, ExecutionError> {
    body.get(key).map(truthy).ok_or_else(|| invalid(key))
}

/// Parses the optional integer `key` of `body` like `int(str(value))`.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when a present value is not an integer.
pub fn optional_i64(body: &Value, key: &str) -> Result<Option<i64>, ExecutionError> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => string_field(value, key)?
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| invalid(key)),
    }
}

/// Parses the required integer `key` of `body` like `int(str(value))`.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when it is missing or not an integer.
pub fn i64_field(body: &Value, key: &str) -> Result<i64, ExecutionError> {
    optional_i64(body, key)?.ok_or_else(|| invalid(key))
}
