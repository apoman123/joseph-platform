// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Wire helpers shared by the live venue adapters (port of `wire.py`).
//!
//! * Canonical instrument ids are `{venue}:perp:{venue_market_id}` (e.g.
//!   `binance:perp:BTCUSDT`, `mexc:perp:BTC_USDT`).
//! * Decimals go on the wire as plain strings (never floats or exponents).
//! * Joseph client order ids are `j` + 30 hex digits with an optional
//!   protective suffix (`-sl`, `-tp1` ...). Venues that only accept a
//!   128-bit id get a reversible `cloid`; venues limited to 32 characters
//!   get a reversible compact id.

use joseph_execution_core::decimals;
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::PortResult;
use rust_decimal::Decimal;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// First byte of a primary leg's cloid.
const TAG_PRIMARY: u8 = 0x00;
/// First byte of a stop-loss leg's cloid.
const TAG_STOP: u8 = 0x01;
/// Base of the take-profit legs' first byte.
const TAG_TP_BASE: u8 = 0x10;
/// First byte of a hashed (one-way) cloid.
const TAG_HASHED: u8 = 0xFF;
/// Digits of the compact take-profit leg number.
const BASE36: &str = "0123456789abcdefghijklmnopqrstuvwxyz";

/// Extracts the venue market id from a canonical perp `instrument_id` of
/// `venue`.
///
/// # Errors
///
/// `UNSUPPORTED` (refused before sending) for another venue or a
/// non-perpetual market.
pub fn symbol_of(venue: &str, instrument_id: &str) -> PortResult<String> {
    let parts: Vec<&str> = instrument_id.splitn(3, ':').collect();
    if parts.len() != 3 || parts[0] != venue || parts[1] != "perp" {
        return Err(ExecutionError::adapter_unavailable(
            ErrorCode::Unsupported,
            format!(
                "{venue} trades perpetuals only; got {}",
                py_repr_str(instrument_id)
            ),
        ));
    }
    Ok(parts[2].to_owned())
}

/// Builds the canonical perp instrument id of `symbol` on `venue`.
pub fn instrument_of(venue: &str, symbol: &str) -> String {
    format!("{venue}:perp:{symbol}")
}

/// Formats `value` for the wire (no exponent, no trailing zeros).
pub fn text(value: Decimal) -> String {
    decimals::fmt(value)
}

/// Parses a venue number (string or JSON number); `0` for a missing
/// value, `null` or `""`.
///
/// # Errors
///
/// `INTERNAL` for booleans, containers or text that is not a finite
/// decimal (Python raises `ValueError`).
pub fn dec(value: Option<&Value>) -> PortResult<Decimal> {
    Ok(opt_dec(value)?.unwrap_or(Decimal::ZERO))
}

/// Parses an optional venue number: `None` for a missing value, `null`
/// or `""`; zero stays zero.
///
/// # Errors
///
/// `INTERNAL` for booleans, containers or text that is not a finite
/// decimal.
pub fn opt_dec(value: Option<&Value>) -> PortResult<Option<Decimal>> {
    let text = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) if s.is_empty() => return Ok(None),
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => {
            return Err(bad_number(other));
        }
    };
    decimals::parse(&text)
        .map(Some)
        .map_err(|_| bad_number(value.unwrap_or(&Value::Null)))
}

/// Returns the error of an unreadable venue number.
fn bad_number(value: &Value) -> ExecutionError {
    ExecutionError::new(
        ErrorCode::Internal,
        format!(
            "venue sent a non-numeric value: {}",
            crate::pyjson::head(&value.to_string(), 40)
        ),
    )
}

/// Splits a Joseph client order id into its 30 hex digits and leg (`""`,
/// `sl` or `tpN` with 1-3 digits), or `None` for other ids.
fn joseph_parts(client_order_id: &str) -> Option<(&str, Option<&str>)> {
    let rest = client_order_id.strip_prefix('j')?;
    let (body, leg) = match rest.split_once('-') {
        Some((body, leg)) => (body, Some(leg)),
        None => (rest, None),
    };
    if body.len() != 30 || !body.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    match leg {
        None | Some("sl") => Some((body, leg)),
        Some(other) => {
            let digits = other.strip_prefix("tp")?;
            (!digits.is_empty() && digits.len() <= 3 && digits.bytes().all(|b| b.is_ascii_digit()))
                .then_some((body, leg))
        }
    }
}

/// Returns the lowercase hex SHA-256 of `text`.
fn sha256_hex(text: &str) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(text.as_bytes()))
}

/// Encodes `client_order_id` as a 128-bit hex `cloid` (`0x` + 32 hex
/// digits).
///
/// Joseph ids encode reversibly: a tag byte (primary, stop-loss, or
/// take-profit leg `n` as `0x10 + n` for `n` up to 238) and the 30 hex
/// digits. Other ids and larger leg numbers hash (tag `ff`).
pub fn cloid_of(client_order_id: &str) -> String {
    let hashed = || format!("0x{TAG_HASHED:02x}{}", &sha256_hex(client_order_id)[..30]);
    let Some((body, leg)) = joseph_parts(client_order_id) else {
        return hashed();
    };
    let tag = match leg {
        None => TAG_PRIMARY,
        Some("sl") => TAG_STOP,
        Some(tp) => {
            let index: u32 = tp[2..].parse().unwrap_or(0);
            if !(1..=u32::from(TAG_HASHED - TAG_TP_BASE - 1)).contains(&index) {
                return hashed();
            }
            // In range 1..=238, so the tag fits a byte.
            TAG_TP_BASE + u8::try_from(index).unwrap_or(0)
        }
    };
    format!("0x{tag:02x}{body}")
}

/// Decodes a `cloid` produced by [`cloid_of`]; `None` for hashed or
/// foreign cloids.
pub fn client_id_of_cloid(cloid: &str) -> Option<String> {
    let lower = cloid.to_lowercase();
    let hex = lower.strip_prefix("0x")?;
    if hex.len() != 32 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let tag = u8::from_str_radix(&hex[..2], 16).ok()?;
    let body = &hex[2..];
    match tag {
        TAG_PRIMARY => Some(format!("j{body}")),
        TAG_STOP => Some(format!("j{body}-sl")),
        t if TAG_TP_BASE < t && t < TAG_HASHED => Some(format!("j{body}-tp{}", t - TAG_TP_BASE)),
        _ => None,
    }
}

/// Whether `id` is 1-32 characters of `A-Z a-z 0-9 _ -`.
fn compact_safe(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Whether `id` is 30 lowercase hex digits.
fn hex30(id: &str) -> bool {
    id.len() == 30 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns the hex body of a compact stop-loss id (`s<hex>`).
fn compact_stop(id: &str) -> Option<&str> {
    id.strip_prefix('s').filter(|body| hex30(body))
}

/// Returns the leg digit and hex body of a compact take-profit id
/// (`t<n><hex>`).
fn compact_tp(id: &str) -> Option<(char, &str)> {
    let rest = id.strip_prefix('t')?;
    let digit = rest.chars().next()?;
    if !(digit.is_ascii_digit() || digit.is_ascii_lowercase()) {
        return None;
    }
    let body = &rest[digit.len_utf8()..];
    hex30(body).then_some((digit, body))
}

/// Encodes `client_order_id` in at most 32 safe characters (Bitget
/// `clientOid`, MEXC `externalOid`).
///
/// Joseph ids encode reversibly: `j<hex>` (primary, unchanged), `s<hex>`
/// (stop-loss) and `t<n><hex>` (take-profit leg `n`, base 36). Other ids
/// pass through when short and safe, else hash to `h...` (one-way).
pub fn compact_id_of(client_order_id: &str) -> String {
    if let Some((body, leg)) = joseph_parts(client_order_id) {
        match leg {
            None => return client_order_id.to_owned(),
            Some("sl") => return format!("s{body}"),
            Some(tp) => {
                let index: usize = tp[2..].parse().unwrap_or(0);
                if (1..BASE36.len()).contains(&index) {
                    return format!("t{}{body}", &BASE36[index..=index]);
                }
            }
        }
    } else if compact_safe(client_order_id)
        && compact_stop(client_order_id).is_none()
        && compact_tp(client_order_id).is_none()
    {
        return client_order_id.to_owned();
    }
    format!("h{}", &sha256_hex(client_order_id)[..31])
}

/// Decodes [`compact_id_of`]: primary and pass-through ids come back
/// unchanged, hashed ids give `None`.
pub fn client_id_of_compact(venue_id: &str) -> Option<String> {
    if let Some(body) = compact_stop(venue_id) {
        return Some(format!("j{body}-sl"));
    }
    if let Some((digit, body)) = compact_tp(venue_id) {
        let index = BASE36.find(digit).unwrap_or(0);
        return Some(format!("j{body}-tp{index}"));
    }
    if venue_id.starts_with('h') && venue_id.chars().count() == 32 {
        return None;
    }
    Some(venue_id.to_owned())
}

/// Derives a stable integer index in `[1, 2**bits - 1]` from
/// `client_order_id` (truncated SHA-256; Lighter's `client_order_index`).
pub fn index_of(client_order_id: &str, bits: u32) -> u64 {
    let digest = Sha256::digest(client_order_id.as_bytes());
    let mut head = [0u8; 8];
    head.copy_from_slice(&digest[..8]);
    let modulus = (1u128 << bits) - 1;
    let value = u128::from(u64::from_be_bytes(head)) % modulus;
    // value < 2**bits - 1 <= u64::MAX for bits <= 64.
    u64::try_from(value + 1).unwrap_or(u64::MAX)
}

/// Returns Python's `repr()` of a string (single quotes).
pub(crate) fn py_repr_str(text: &str) -> String {
    if text.contains('\'') && !text.contains('"') {
        format!("\"{text}\"")
    } else {
        format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A Joseph client order id.
    const CID: &str = "j0123456789abcdef0123456789abcd";

    /// Round-trips cloids and compact ids of every leg kind.
    #[test]
    fn codecs_round_trip() {
        for cid in [
            CID.to_owned(),
            format!("{CID}-sl"),
            format!("{CID}-tp1"),
            format!("{CID}-tp238"),
        ] {
            assert_eq!(client_id_of_cloid(&cloid_of(&cid)), Some(cid.clone()));
        }
        assert_eq!(cloid_of(CID), "0x000123456789abcdef0123456789abcd");
        assert!(cloid_of(&format!("{CID}-tp239")).starts_with("0xff"));
        assert_eq!(client_id_of_cloid(&cloid_of("foreign")), None);
        for cid in [CID.to_owned(), format!("{CID}-sl"), format!("{CID}-tp35")] {
            let compact = compact_id_of(&cid);
            assert!(compact.len() <= 32);
            assert_eq!(client_id_of_compact(&compact), Some(cid));
        }
        assert_eq!(compact_id_of("abc-1"), "abc-1");
        assert!(compact_id_of(&format!("{CID}-tp36")).starts_with('h'));
        assert_eq!(client_id_of_compact(&compact_id_of("has space")), None);
        assert!((1..1 << 48).contains(&index_of(CID, 48)));
    }

    /// Splits symbols and parses venue numbers.
    #[test]
    fn symbols_and_decimals() {
        assert_eq!(
            symbol_of("binance", "binance:perp:BTCUSDT").unwrap(),
            "BTCUSDT"
        );
        let err = symbol_of("binance", "binance:spot:BTCUSDT").unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert!(err.is_unavailable());
        assert_eq!(
            err.message,
            "binance trades perpetuals only; got 'binance:spot:BTCUSDT'"
        );
        assert_eq!(dec(Some(&json!(""))).unwrap(), Decimal::ZERO);
        assert_eq!(opt_dec(Some(&json!("0"))).unwrap(), Some(Decimal::ZERO));
        assert_eq!(opt_dec(None).unwrap(), None);
        assert_eq!(text(dec(Some(&json!("0.0010"))).unwrap()), "0.001");
        assert!(dec(Some(&json!(true))).is_err());
        assert!(dec(Some(&json!("abc"))).is_err());
    }
}
