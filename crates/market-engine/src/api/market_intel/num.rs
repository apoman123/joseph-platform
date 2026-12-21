// SPDX-License-Identifier: MIT
//! Shared value formatting of the market-intel ports: the Python
//! service's `repr`/`str` coercions, optional-decimal parsing, half-even
//! rounding and the timestamp texts the ported endpoints publish.

use jiff::{Timestamp, civil, tz::TimeZone};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::Value;
use std::str::FromStr;

/// Formats an optional decimal the way the Python service's
/// `decimals.format_optional` does: plain text, trailing zeros removed.
pub fn format_optional(value: Option<Decimal>) -> Option<String> {
    value.map(joseph_market_core::snapshot::format_decimal)
}

/// Returns whether `value` is falsy for the Python `or` chain: null, the
/// empty string, zero, false or an empty container.
pub fn py_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !*flag,
        Value::Number(number) => number
            .as_i64()
            .map_or_else(|| number.as_f64().is_some_and(|f| f == 0.0), |i| i == 0),
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
    }
}

/// Coerces `value` to text the way Python's `str()` does for the scalar
/// JSON shapes the providers publish; containers degrade to empty text.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(number) => match number.as_i64() {
            Some(integer) => integer.to_string(),
            None => number
                .as_f64()
                .map_or_else(|| number.to_string(), |f| f.to_string()),
        },
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => String::new(),
    }
}

/// Returns `value` as text when it is present and truthy, else `default`
/// (the Python `str(row.get(key) or default)`).
pub fn py_str_or(value: Option<&Value>, default: &str) -> String {
    match value {
        Some(value) if !py_falsy(value) => py_str(value),
        _ => default.to_owned(),
    }
}

/// Returns the first truthy of two row fields as text (the Python
/// `str(row.get(a) or row.get(b) or default)`).
pub fn py_str_or_two(first: Option<&Value>, second: Option<&Value>, default: &str) -> String {
    if first.is_some_and(|value| !py_falsy(value)) {
        return py_str(first.unwrap());
    }
    py_str_or(second, default)
}

/// Parses a venue numeric the way Python's `base.opt_dec` does: null and
/// the empty string are absent, numbers convert without float rounding
/// (floats through their shortest round-trip text, Python's `repr`).
/// Malformed or unsupported values degrade to `None`.
pub fn opt_dec(value: Option<&Value>) -> Option<Decimal> {
    let value = value?;
    match value {
        Value::Null => None,
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => from_str_scaled(text).ok(),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                return Some(Decimal::from(integer));
            }
            number
                .as_f64()
                .and_then(|f| from_str_scaled(&f.to_string()).ok())
        }
        // Python rejects booleans and containers here; the port treats
        // them as absent instead of failing the whole read.
        Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Parses decimal text, rejecting exponents Python's `Decimal(str)`
/// would also accept and values rust_decimal cannot hold.
fn from_str_scaled(text: &str) -> Result<Decimal, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("empty".to_owned());
    }
    trimmed.parse::<Decimal>().map_err(|err| err.to_string())
}

/// Rounds `value` to `places` decimals half-even and converts it to the
/// response float, the way Python's `float(round(value, places))` does.
pub fn round_f64(value: Option<Decimal>, places: u32) -> Option<f64> {
    value.map(|value| {
        value
            .round_dp_with_strategy(places, RoundingStrategy::MidpointNearestEven)
            .to_f64()
            .unwrap_or_default()
    })
}

/// Percentage change from `reference` to `price`, the ported
/// `_change_pct`: two decimals half-even, `None` without both prices or
/// with a zero reference.
pub fn change_pct(price: Option<Decimal>, reference: Option<Decimal>) -> Option<f64> {
    let (price, reference) = (price?, reference?);
    if reference.is_zero() {
        return None;
    }
    round_f64(
        Some((price - reference) / reference * Decimal::ONE_HUNDRED),
        2,
    )
}

/// Rounds a float the way Python's `round(value, places)` does: correct
/// rounding of the exact binary value with ties to even.
pub fn round_float(value: f64, places: usize) -> f64 {
    format!("{value:.places$}").parse::<f64>().unwrap_or(value)
}

/// Formats epoch milliseconds as the Python `isoformat()` text of a UTC
/// datetime, e.g. `2026-12-16T12:00:00+00:00`, with the microsecond part
/// when the millisecond part is non-zero.
pub fn iso_timestamp(now_ms: u64) -> String {
    let (date, hour, minute, second, micros) = utc_parts(now_ms);
    let fraction = if micros == 0 {
        String::new()
    } else {
        format!(".{micros:06}")
    };
    format!("{date}T{hour:02}:{minute:02}:{second:02}{fraction}+00:00")
}

/// Returns the UTC calendar day of epoch milliseconds, e.g. `2026-12-16`.
pub fn iso_date(now_ms: u64) -> String {
    utc_parts(now_ms).0.to_string()
}

/// Formats epoch milliseconds the way TradingMCP published them:
/// `2026-12-15 21:19 UTC`.
pub fn fmt_time(ts_ms: u64) -> String {
    let (date, hour, minute, _, _) = utc_parts(ts_ms);
    format!("{date} {hour:02}:{minute:02} UTC")
}

/// Formats epoch milliseconds as RFC-3339 UTC with three-digit
/// milliseconds, the way the Python `stamps.rfc3339` does.
pub fn rfc3339(ts_ms: u64) -> String {
    let (date, hour, minute, second, _) = utc_parts(ts_ms);
    format!(
        "{date}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        ts_ms % 1000
    )
}

/// Parses an RFC-3339 timestamp with up to nanosecond precision to
/// truncated UTC epoch milliseconds; malformed text is `None`.
pub fn rfc3339_ms(text: &str) -> Option<u64> {
    let parsed = Timestamp::from_str(text).ok()?;
    u64::try_from(parsed.as_millisecond()).ok()
}

/// Splits epoch milliseconds into the UTC date, the whole-second clock
/// and the microsecond remainder of the millisecond part.
fn utc_parts(now_ms: u64) -> (civil::Date, i8, i8, i8, u32) {
    let timestamp = Timestamp::from_millisecond(now_ms.try_into().unwrap_or(i64::MAX))
        .expect("epoch milliseconds within the timestamp range");
    let zoned = timestamp.to_zoned(TimeZone::UTC);
    let time = zoned.time();
    let micros = u32::try_from((now_ms % 1000) * 1000).unwrap_or(0);
    (
        zoned.date(),
        time.hour(),
        time.minute(),
        time.second(),
        micros,
    )
}

/// Returns the New York time zone rules bundled with jiff.
pub fn new_york() -> TimeZone {
    TimeZone::get("America/New_York").expect("bundled time zone database")
}

/// Converts a New York wall-clock moment to UTC epoch milliseconds, the
/// Python `_ny_ms`.
pub fn ny_ms(day: civil::Date, hour: u8, minute: u8) -> Option<u64> {
    let time = civil::Time::new(hour as i8, minute as i8, 0, 0).ok()?;
    let zoned = day.to_datetime(time).to_zoned(new_york()).ok()?;
    u64::try_from(zoned.timestamp().as_millisecond()).ok()
}

/// Returns the New York calendar date of epoch milliseconds, the Python
/// `stamps.ny_date`.
pub fn ny_date(now_ms: u64) -> Option<civil::Date> {
    let timestamp = Timestamp::from_millisecond(now_ms.try_into().unwrap_or(i64::MAX))
        .expect("epoch milliseconds within the timestamp range");
    Some(timestamp.to_zoned(new_york()).date())
}

/// Formats a list of strings the way a Python f-string renders it:
/// `['2026-12-16', '2026-12-23']` with `repr` quoting of each entry.
pub fn py_list_repr(items: &[String]) -> String {
    let body: Vec<String> = items
        .iter()
        .map(|item| {
            let quote = if item.contains('\'') && !item.contains('"') {
                '"'
            } else {
                '\''
            };
            format!("{quote}{item}{quote}")
        })
        .collect();
    format!("[{}]", body.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Mirrors the Python `opt_dec` and rounding edges.
    #[test]
    fn parses_and_rounds_like_python() {
        assert_eq!(opt_dec(Some(&json!(null))), None);
        assert_eq!(opt_dec(Some(&json!(""))), None);
        assert_eq!(opt_dec(Some(&json!(689.42))), Some(Decimal::new(68942, 2)));
        assert_eq!(opt_dec(Some(&json!("12.5"))), Some(Decimal::new(125, 1)));
        assert_eq!(opt_dec(Some(&json!(true))), None);
        assert_eq!(round_f64(Some(Decimal::new(-11485, 4)), 2), Some(-1.15));
        assert_eq!(round_f64(Some(Decimal::new(550, 0)), 2), Some(550.0));
        assert_eq!(
            change_pct(Some(Decimal::new(68942, 2)), Some(Decimal::new(69743, 2))),
            Some(-1.15)
        );
        assert_eq!(change_pct(None, Some(Decimal::ONE)), None);
        assert_eq!(change_pct(Some(Decimal::ONE), Some(Decimal::ZERO)), None);
        assert_eq!(round_float(0.5333333333, 3), 0.533);
        assert_eq!(round_float(1.0, 3), 1.0);
    }

    /// Mirrors the Python timestamp texts.
    #[test]
    fn formats_timestamps_like_python() {
        // Known texts converted to epoch milliseconds the way jiff does.
        let ms_of = |text: &str| Timestamp::from_str(text).unwrap().as_millisecond() as u64;
        let noon = ms_of("2026-12-16T12:00:00Z");
        assert_eq!(iso_timestamp(noon), "2026-12-16T12:00:00+00:00");
        assert_eq!(
            iso_timestamp(noon + 123),
            "2026-12-16T12:00:00.123000+00:00"
        );
        assert_eq!(iso_date(noon), "2026-12-16");
        assert_eq!(rfc3339(noon + 7), "2026-12-16T12:00:00.007Z");
        assert_eq!(
            rfc3339_ms("2026-12-15T21:09:10.4Z"),
            Some(ms_of("2026-12-15T21:09:10.400Z"))
        );
        assert_eq!(rfc3339_ms("nonsense"), None);
        assert_eq!(py_list_repr(&["2026-12-16".to_owned()]), "['2026-12-16']");
        // 04:00 New York on 2026-12-15 is 09:00 UTC (EST).
        assert_eq!(
            ny_ms(civil::date(2026, 12, 15), 4, 0),
            Some(ms_of("2026-12-15T09:00:00Z"))
        );
        assert_eq!(
            ny_date(ms_of("2026-12-15T09:00:00Z")),
            Some(civil::date(2026, 12, 15))
        );
    }

    /// Mirrors the Python `str()`/`or` coercions.
    #[test]
    fn coerces_values_like_python() {
        assert_eq!(py_str(&json!("x")), "x");
        assert_eq!(py_str(&json!(null)), "None");
        assert_eq!(py_str(&json!(5)), "5");
        assert_eq!(py_str(&json!(2.5)), "2.5");
        assert!(py_falsy(&json!("")));
        assert!(py_falsy(&json!(0)));
        assert!(py_falsy(&json!(false)));
        assert!(py_falsy(&json!(null)));
        assert!(!py_falsy(&json!(1)));
        assert_eq!(
            format_optional(Some(Decimal::new(947005, 1))),
            Some("94700.5".to_owned())
        );
        assert_eq!(format_optional(None), None);
    }
}
