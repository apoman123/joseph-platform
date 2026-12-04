// SPDX-License-Identifier: AGPL-3.0-only
//! Anchors: the data-space points drawings are stored as.
//!
//! An anchor is a UTC epoch millisecond time and an exact decimal price, so a
//! drawing stays on the same candles and prices across zoom, scroll, resize
//! and timeframe changes. On the wire (contract `DrawingAnchor`) the price is
//! a decimal string.

use std::fmt;
use std::str::FromStr;

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};

/// A data-space point of a drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Anchor {
    /// UTC epoch milliseconds (a bar open time, or any time past the bars).
    pub time_ms: i64,
    /// Exact price in quote currency, a decimal string on the wire.
    #[serde(with = "decimal_string")]
    pub price: Decimal,
}

impl Anchor {
    /// Returns the anchor at `time_ms` and `price`.
    pub const fn new(time_ms: i64, price: Decimal) -> Anchor {
        Anchor { time_ms, price }
    }

    /// Returns the price as a display float (lossy; for pixels only).
    pub fn price_f64(&self) -> f64 {
        self.price.to_f64().unwrap_or(f64::NAN)
    }

    /// Returns `self` moved by `delta_ms` and `delta_price`, or `None` when
    /// the time or price overflows.
    pub fn translated(&self, delta_ms: i64, delta_price: Decimal) -> Option<Anchor> {
        Some(Anchor {
            time_ms: self.time_ms.checked_add(delta_ms)?,
            price: self.price.checked_add(delta_price)?,
        })
    }
}

impl fmt::Display for Anchor {
    /// Writes the anchor as `time_ms@price`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.time_ms, self.price)
    }
}

/// Parses a contract `DecimalString` (`-?(0|[1-9][0-9]*)(\.[0-9]+)?`, at most
/// 64 characters) exactly, keeping its scale. Returns `None` for anything
/// else, including exponents and values beyond `Decimal`'s 28 digits.
pub fn parse_decimal_string(text: &str) -> Option<Decimal> {
    let bytes = text.as_bytes();
    let digits = bytes.strip_prefix(b"-").unwrap_or(bytes);
    let (int, frac) = match digits.iter().position(|&b| b == b'.') {
        Some(dot) => (&digits[..dot], Some(&digits[dot + 1..])),
        None => (digits, None),
    };
    let valid = text.len() <= 64
        && !int.is_empty()
        && int.iter().all(u8::is_ascii_digit)
        && (int == b"0" || int[0] != b'0')
        && frac.is_none_or(|f| !f.is_empty() && f.iter().all(u8::is_ascii_digit));
    if !valid {
        return None;
    }
    Decimal::from_str(text).ok()
}

/// Serde helpers writing a `Decimal` as a contract decimal string.
pub(crate) mod decimal_string {
    use rust_decimal::Decimal;
    use serde::{Deserialize, Deserializer, Serializer, de};

    /// Writes `value` as its decimal string (scale kept).
    pub fn serialize<S: Serializer>(value: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(value)
    }

    /// Reads a contract decimal string into a `Decimal`, rejecting numbers
    /// and malformed strings.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
        let text = String::deserialize(deserializer)?;
        super::parse_decimal_string(&text)
            .ok_or_else(|| de::Error::custom(format!("not a decimal string: {text:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Contract decimal strings parse exactly and keep their scale.
    #[test]
    fn parses_contract_decimals() {
        assert_eq!(
            parse_decimal_string("94000.50").unwrap().to_string(),
            "94000.50"
        );
        assert_eq!(
            parse_decimal_string("-0.001").unwrap().to_string(),
            "-0.001"
        );
        for bad in ["", "-", "1.", ".5", "01", "1e5", "+1", "1,5", " 1", "NaN"] {
            assert_eq!(parse_decimal_string(bad), None, "{bad}");
        }
    }

    /// Anchors serialize the contract way, price as a string.
    #[test]
    fn anchor_wire_shape() {
        let anchor = Anchor::new(1_000, Decimal::new(9_500_050, 2));
        let json = serde_json::to_string(&anchor).unwrap();
        assert_eq!(json, r#"{"time_ms":1000,"price":"95000.50"}"#);
        assert_eq!(serde_json::from_str::<Anchor>(&json).unwrap(), anchor);
        assert!(serde_json::from_str::<Anchor>(r#"{"time_ms":1,"price":1.5}"#).is_err());
    }
}
