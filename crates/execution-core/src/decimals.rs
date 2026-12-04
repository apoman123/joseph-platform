// SPDX-License-Identifier: AGPL-3.0-only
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
}
