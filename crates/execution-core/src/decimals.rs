// SPDX-License-Identifier: MIT
//! Exact decimal helpers for money, prices and quantities.
//!
//! Mirrors `joseph_execution.domain.decimals`: values are
//! [`rust_decimal::Decimal`] in memory and plain decimal strings on the wire.

use rust_decimal::{Decimal, RoundingStrategy};
use std::str::FromStr;

use crate::error::{ErrorCode, ExecutionError};

/// Basis points in one whole (100%).
pub const BPS: Decimal = Decimal::from_parts(10_000, 0, 0, false, 0);

/// One hundred, the percent scale.
pub const HUNDRED: Decimal = Decimal::ONE_HUNDRED;

/// Parses decimal text without binary-float artefacts.
///
/// Surrounding whitespace is stripped and scientific notation (`1e3`) is
/// accepted like Python's `Decimal`; NaN and infinities are rejected.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when `text` is not a finite decimal.
pub fn parse(text: &str) -> Result<Decimal, ExecutionError> {
    let trimmed = text.trim();
    let parsed = Decimal::from_str(trimmed)
        .or_else(|_| Decimal::from_scientific(trimmed))
        .map_err(|_| {
            ExecutionError::new(
                ErrorCode::ValidationFailed,
                format!("not a decimal: {text:?}"),
            )
        })?;
    Ok(parsed)
}

/// Parses an optional decimal; `None` and `""` mean absent.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when a present `text` is not a decimal.
pub fn parse_optional(text: Option<&str>) -> Result<Option<Decimal>, ExecutionError> {
    match text {
        None | Some("") => Ok(None),
        Some(value) => parse(value).map(Some),
    }
}

/// Formats `value` as a contract `DecimalString`.
///
/// Plain notation without exponent or trailing zeros; `"0"` for zero,
/// including negative zero.
pub fn fmt(value: Decimal) -> String {
    if value.is_zero() {
        return "0".to_owned();
    }
    value.normalize().to_string()
}

/// Formats an optional `value`; `None` stays `None`.
pub fn fmt_optional(value: Option<Decimal>) -> Option<String> {
    value.map(fmt)
}

/// Returns the largest multiple of `step` not above `value`.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when `step` is not positive.
pub fn floor_to_step(value: Decimal, step: Decimal) -> Result<Decimal, ExecutionError> {
    positive_step(step)?;
    Ok((value / step).floor() * step)
}

/// Returns the smallest multiple of `step` not below `value`.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when `step` is not positive.
pub fn ceil_to_step(value: Decimal, step: Decimal) -> Result<Decimal, ExecutionError> {
    Ok(-floor_to_step(-value, step)?)
}

/// Rounds `value` to the nearest multiple of `step`, half-even on a tie.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when `step` is not positive.
pub fn round_to_step(value: Decimal, step: Decimal) -> Result<Decimal, ExecutionError> {
    positive_step(step)?;
    let units = (value / step).round_dp_with_strategy(0, RoundingStrategy::MidpointNearestEven);
    Ok(units * step)
}

/// Checks whether `value` is an exact multiple of `step`.
///
/// Returns false when it is not, or when `step` is not positive.
pub fn is_multiple(value: Decimal, step: Decimal) -> bool {
    if step <= Decimal::ZERO {
        return false;
    }
    let ratio = value / step;
    ratio == ratio.trunc()
}

/// Returns the smallest increment implied by the exponent of `value`.
///
/// Trailing zeros do not count and integers give 1, so `0.010` gives
/// `0.01` (Python `oms.service._quantum`).
pub fn quantum(value: Decimal) -> Decimal {
    let scale = value.normalize().scale();
    Decimal::new(1, scale)
}

/// Significant digits of Python's default `decimal` context.
const PYTHON_PRECISION: u32 = 28;

/// Divides like Python's default `decimal` context: the exact quotient
/// rounded half-even to 28 significant digits.
///
/// Plain [`Decimal`] division keeps up to 28 decimal *places*, so a
/// repeating quotient above 1 gets more significant digits than Python
/// gives (`10 / 3` is `3.3333333333333333333333333333`, Python
/// `3.333333333333333333333333333`). Values the services store or serve
/// (average prices, margins) use this division so both services write and
/// return the same text. A quotient that needs more than 28 decimal places
/// or overflows falls back to plain division, the nearest [`Decimal`] can
/// represent.
///
/// # Panics
///
/// Panics when `denominator` is zero, like `/`.
pub fn py_div(numerator: Decimal, denominator: Decimal) -> Decimal {
    assert!(!denominator.is_zero(), "division by zero");
    if numerator.is_zero() {
        return Decimal::ZERO;
    }
    let negative = numerator.is_sign_negative() != denominator.is_sign_negative();
    let divisor = denominator.mantissa().unsigned_abs();
    let mut remainder = numerator.mantissa().unsigned_abs();
    // The quotient is digits * 10^exponent.
    let mut exponent = i64::from(denominator.scale()) - i64::from(numerator.scale());
    let mut digits = remainder / divisor;
    remainder %= divisor;
    // One digit beyond the precision decides the rounding.
    while remainder != 0 && digit_count(digits) <= PYTHON_PRECISION {
        remainder *= 10;
        digits = digits * 10 + remainder / divisor;
        remainder %= divisor;
        exponent -= 1;
    }
    let mut round_digit = 0;
    let mut sticky = remainder != 0;
    while digit_count(digits) > PYTHON_PRECISION {
        sticky |= round_digit != 0;
        round_digit = digits % 10;
        digits /= 10;
        exponent += 1;
    }
    if round_digit > 5 || (round_digit == 5 && (sticky || digits % 2 == 1)) {
        digits += 1;
        if digit_count(digits) > PYTHON_PRECISION {
            digits /= 10;
            exponent += 1;
        }
    }
    let exact = i128::try_from(digits).ok().and_then(|value| {
        let signed = if negative { -value } else { value };
        if exponent <= 0 {
            let scale = u32::try_from(-exponent).ok().filter(|s| *s <= 28)?;
            Decimal::try_from_i128_with_scale(signed, scale).ok()
        } else {
            let power = u32::try_from(exponent).ok()?;
            Decimal::from_i128_with_scale(signed, 0).checked_mul(Decimal::from_i128_with_scale(
                10_i128.checked_pow(power)?,
                0,
            ))
        }
    });
    exact.unwrap_or_else(|| numerator / denominator)
}

/// Rounds like Python's default `decimal` context: half-even to 28
/// significant digits (a value with fewer digits is returned unchanged).
pub fn py_round(value: Decimal) -> Decimal {
    value
        .round_sf_with_strategy(PYTHON_PRECISION, RoundingStrategy::MidpointNearestEven)
        .unwrap_or(value)
}

/// Multiplies like Python's default `decimal` context: the product rounded
/// half-even to 28 significant digits.
///
/// # Panics
///
/// Panics when the product overflows [`Decimal`], like `*`.
pub fn py_mul(left: Decimal, right: Decimal) -> Decimal {
    py_round(left * right)
}

/// Adds like Python's default `decimal` context: the sum rounded half-even
/// to 28 significant digits.
///
/// # Panics
///
/// Panics when the sum overflows [`Decimal`], like `+`.
pub fn py_add(left: Decimal, right: Decimal) -> Decimal {
    py_round(left + right)
}

/// Returns the number of decimal digits of `value` (0 for 0).
fn digit_count(value: u128) -> u32 {
    if value == 0 { 0 } else { value.ilog10() + 1 }
}

/// Rejects a non-positive `step`.
///
/// # Errors
///
/// Returns `VALIDATION_FAILED` when `step` is not positive.
fn positive_step(step: Decimal) -> Result<(), ExecutionError> {
    if step <= Decimal::ZERO {
        return Err(ExecutionError::new(
            ErrorCode::ValidationFailed,
            "step must be positive",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a decimal from text in tests.
    fn d(text: &str) -> Decimal {
        parse(text).expect("test decimals are valid")
    }

    /// Formats without exponent or trailing zeros, and zero as "0".
    #[test]
    fn formats_contract_decimal_strings() {
        let cases = [
            ("1.50", "1.5"),
            ("100", "100"),
            ("1E+3", "1000"),
            ("-0.000", "0"),
            ("0.00010", "0.0001"),
            ("-2.5000", "-2.5"),
        ];
        for (input, expected) in cases {
            assert_eq!(fmt(d(input)), expected, "{input}");
        }
    }

    /// Parses padded and scientific text and rejects garbage.
    #[test]
    fn parses_like_python_decimal() {
        assert_eq!(d(" 0.1 "), Decimal::new(1, 1));
        assert_eq!(d("1e3"), Decimal::from(1000));
        assert!(parse("abc").is_err());
        assert!(parse("NaN").is_err());
        assert_eq!(parse_optional(Some("")).expect("empty is absent"), None);
        assert_eq!(parse_optional(None).expect("none is absent"), None);
    }

    /// Floors, ceils and rounds half-even to a step.
    #[test]
    fn steps_round_like_python() {
        assert_eq!(floor_to_step(d("1.239"), d("0.01")).unwrap(), d("1.23"));
        assert_eq!(floor_to_step(d("-1.231"), d("0.01")).unwrap(), d("-1.24"));
        assert_eq!(ceil_to_step(d("1.231"), d("0.01")).unwrap(), d("1.24"));
        assert_eq!(round_to_step(d("1.25"), d("0.1")).unwrap(), d("1.2"));
        assert_eq!(round_to_step(d("1.35"), d("0.1")).unwrap(), d("1.4"));
        assert!(floor_to_step(d("1"), Decimal::ZERO).is_err());
        assert!(round_to_step(d("1"), d("-1")).is_err());
    }

    /// Detects exact multiples and refuses non-positive steps.
    #[test]
    fn detects_multiples() {
        assert!(is_multiple(d("0.30"), d("0.1")));
        assert!(!is_multiple(d("0.31"), d("0.1")));
        assert!(!is_multiple(d("1"), Decimal::ZERO));
    }

    /// Derives the quantum from the significant exponent.
    #[test]
    fn derives_quantum() {
        assert_eq!(quantum(d("0.010")), d("0.01"));
        assert_eq!(quantum(d("5")), Decimal::ONE);
        assert_eq!(quantum(d("500")), Decimal::ONE);
    }

    /// Divides to Python's 28 significant digits, half-even, with the
    /// quotients `str(Decimal(a) / Decimal(b))` gives in Python.
    #[test]
    fn divides_like_python_decimal_context() {
        let cases = [
            ("10", "3", "3.333333333333333333333333333"),
            ("2", "3", "0.6666666666666666666666666667"),
            (
                "6557.550393991416309012875536",
                "3",
                "2185.850131330472103004291845",
            ),
            ("95010.3", "7", "13572.9"),
            ("1", "4", "0.25"),
            ("-200.5", "3", "-66.83333333333333333333333333"),
            ("123456789.123456789", "0.0003", "411522630411.52263"),
            ("5", "6", "0.8333333333333333333333333333"),
            ("2.675", "1", "2.675"),
            ("0", "7", "0"),
        ];
        for (a, b, expected) in cases {
            assert_eq!(fmt(py_div(d(a), d(b))), expected, "{a} / {b}");
        }
        // Products and sums round to 28 significant digits before the
        // next operation, as in Python: entry * quantity / leverage.
        let margin = |entry: &str, qty: &str, leverage: &str| {
            fmt(py_div(py_mul(d(entry), d(qty)), d(leverage)))
        };
        assert_eq!(
            margin("2185.850131330472103004291845", "0.37", "3"),
            "269.5881828640915593705293275"
        );
        assert_eq!(
            margin("95010.33333333333333333333333", "1.7", "7"),
            "23073.9380952380952380952381"
        );
        assert_eq!(
            fmt(py_mul(d("3.333333333333333333333333333"), d("3"))),
            "9.999999999999999999999999999"
        );
        assert_eq!(
            fmt(py_add(d("0.6666666666666666666666666667"), d("1000"))),
            "1000.666666666666666666666667"
        );
        // Beyond 28 decimal places Decimal falls back to plain division.
        assert_eq!(py_div(d("0.01"), d("3")), d("0.01") / d("3"));
    }
}
