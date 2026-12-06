// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Python float semantics at the broker boundary.
//!
//! Broker SDKs and the TWS wire protocol carry prices and quantities as
//! binary floats. The Python adapters convert them with
//! `Decimal(repr(float(value)))` (`base.exact_decimal`) and print floats
//! with `str(float)`; these helpers reproduce both exactly, so the Rust
//! adapters report the same decimals and send the same text. `f64` stays
//! inside this module and the wire codecs.

use std::str::FromStr;

use rust_decimal::Decimal;

/// IBKR's "unset" double (`sys.float_info.max`).
pub const UNSET_DOUBLE: f64 = f64::MAX;

/// Parses `text` the way Python's `float(text)` does (surrounding
/// whitespace allowed); `None` when Python would raise.
pub fn parse(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned = trimmed.replace('_', "");
    // Python accepts "inf", "infinity" and "nan" in any case, like Rust.
    f64::from_str(&cleaned).ok()
}

/// Returns Python's `repr(value)`: the shortest round-trip digits, in
/// fixed notation for decimal exponents in `(-4, 16]` (with `.0` for
/// integral values), else scientific (`1e+16`, `1.5e-05`).
pub fn repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_owned();
    }
    // `{:e}` prints the shortest round-trip digits as `d.ddde<exp>`.
    let sci = format!("{value:e}");
    let (mantissa, exponent) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let decpt = exponent + 1;
    let sign = if negative { "-" } else { "" };
    if decpt > -4 && decpt <= 16 {
        let len = i32::try_from(digits.len()).unwrap_or(i32::MAX);
        let body = if decpt <= 0 {
            let zeros = "0".repeat(usize::try_from(-decpt).unwrap_or(0));
            format!("0.{zeros}{digits}")
        } else if decpt >= len {
            let zeros = "0".repeat(usize::try_from(decpt - len).unwrap_or(0));
            format!("{digits}{zeros}.0")
        } else {
            let (int_part, frac) = digits.split_at(usize::try_from(decpt).unwrap_or(0));
            format!("{int_part}.{frac}")
        };
        return format!("{sign}{body}");
    }
    let (head, tail) = digits.split_at(1);
    let mantissa = if tail.is_empty() {
        head.to_owned()
    } else {
        format!("{head}.{tail}")
    };
    let exp_sign = if exponent < 0 { '-' } else { '+' };
    format!("{sign}{mantissa}e{exp_sign}{:02}", exponent.abs())
}

/// Returns `Decimal(repr(value))`; `None` for non-finite values and values
/// outside the decimal range.
pub fn to_decimal(value: f64) -> Option<Decimal> {
    if !value.is_finite() {
        return None;
    }
    let text = repr(value);
    if text.contains('e') {
        Decimal::from_scientific(&text).ok()
    } else {
        Decimal::from_str(&text).ok()
    }
}

/// Returns `Decimal(repr(float(text)))`, the shortest decimal of the float
/// that `text` denotes; `None` when `text` is not a finite float.
pub fn text_to_decimal(text: &str) -> Option<Decimal> {
    parse(text).and_then(to_decimal)
}

/// Returns Python's `round(seconds * 1000)` for broker epoch seconds
/// (ties to even).
pub fn seconds_to_ms(seconds: f64) -> i64 {
    let millis = (seconds * 1_000.0).round_ties_even();
    if millis.is_finite() {
        // Saturating conversion: epoch milliseconds fit an i64 by far.
        millis as i64
    } else {
        0
    }
}

/// Returns the float nearest to `value` (Python `float(Decimal)`).
pub fn from_decimal(value: Decimal) -> f64 {
    value.to_string().parse().unwrap_or(f64::NAN)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks `repr` against Python's output for typical broker values.
    #[test]
    fn repr_matches_python() {
        let cases = [
            (10.0, "10.0"),
            (190.01, "190.01"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (1e15, "1000000000000000.0"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (-2.5, "-2.5"),
            (0.0, "0.0"),
            (123_456_789.125, "123456789.125"),
            (f64::MAX, "1.7976931348623157e+308"),
        ];
        for (value, expected) in cases {
            assert_eq!(repr(value), expected, "{value}");
        }
    }

    /// Checks the decimal conversions and millisecond rounding.
    #[test]
    fn decimals_and_milliseconds() {
        assert_eq!(text_to_decimal("190.010").unwrap().to_string(), "190.01");
        assert_eq!(text_to_decimal(" 6 ").unwrap(), Decimal::from(6));
        assert!(text_to_decimal("").is_none());
        assert!(text_to_decimal("inf").is_none());
        assert!(to_decimal(f64::MAX).is_none());
        assert_eq!(seconds_to_ms(1.0005), 1_000);
        assert_eq!(seconds_to_ms(1_700_000_000.123), 1_700_000_000_123);
        assert_eq!(from_decimal(Decimal::new(60_001, 2)), 600.01);
    }
}
