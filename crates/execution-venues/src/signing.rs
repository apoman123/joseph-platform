// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! HMAC request signing shared by the centralized venues (port of
//! `signing.py`).
//!
//! * Binance and MEXC: lowercase hex HMAC-SHA256 of the venue's payload
//!   string ([`hmac_sha256_hex`]).
//! * Bitget: Base64 of the raw HMAC-SHA256 digest ([`hmac_sha256_b64`]).
//! * Bitget and MEXC sign their query string without URL-encoding it
//!   ([`plain_query`]), which is only correct while every name and value is
//!   URL-safe; anything else is refused before signing.
//!
//! Hyperliquid (EIP-712) and Lighter (native signer) sign in their own
//! modules. Secrets and signatures are never logged.

use hmac::{Hmac, Mac};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::PortResult;
use sha2::Sha256;

/// HMAC-SHA256.
type HmacSha256 = Hmac<Sha256>;

/// Returns the raw HMAC-SHA256 of `payload` keyed with `secret`.
fn digest(secret: &str, payload: &str) -> Vec<u8> {
    // HMAC accepts keys of any length, so construction cannot fail.
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .unwrap_or_else(|_| unreachable!("HMAC takes keys of any length"));
    mac.update(payload.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// Signs `payload` with `secret` and returns 64 lowercase hex digits.
pub fn hmac_sha256_hex(secret: &str, payload: &str) -> String {
    data_encoding::HEXLOWER.encode(&digest(secret, payload))
}

/// Signs `payload` with `secret` and returns standard Base64.
pub fn hmac_sha256_b64(secret: &str, payload: &str) -> String {
    data_encoding::BASE64.encode(&digest(secret, payload))
}

/// Whether `byte` is an RFC 3986 unreserved character.
fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

/// Percent-encodes `text` like Python's `urllib.parse.quote(text, safe="")`.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if unreserved(byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Encodes `params` in the given order with RFC 3986 percent-encoding
/// (Python `urlencode(params, quote_via=quote)`); the same string is
/// signed and sent.
pub fn encode_query<K: AsRef<str>, V: AsRef<str>>(params: &[(K, V)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", quote(k.as_ref()), quote(v.as_ref())))
        .collect::<Vec<_>>()
        .join("&")
}

/// Joins `params` in the given order without URL-encoding them (Bitget and
/// MEXC sign and receive the unencoded string).
///
/// # Errors
///
/// `VALIDATION_FAILED` (refused before signing, nothing sent) when a name
/// or value holds a character other than ASCII letters, digits, `-`, `.`,
/// `_` and `~`; the message names `venue` and the parameter.
pub fn plain_query<K: AsRef<str>, V: AsRef<str>>(
    venue: &str,
    params: &[(K, V)],
) -> PortResult<String> {
    for (name, value) in params {
        let (name, value) = (name.as_ref(), value.as_ref());
        if !(name.bytes().all(unreserved) && value.bytes().all(unreserved)) {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::ValidationFailed,
                format!(
                    "{venue}: query parameter {} holds a character that needs URL-encoding, \
                     which this venue's signature does not allow; nothing was sent",
                    crate::wire::py_repr_str(name)
                ),
            ));
        }
    }
    Ok(params
        .iter()
        .map(|(k, v)| format!("{}={}", k.as_ref(), v.as_ref()))
        .collect::<Vec<_>>()
        .join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reproduces the Binance USDⓈ-M documentation's HMAC example.
    #[test]
    fn binance_documented_example() {
        let secret = "2b5eb11e18796d12d88f13dc27dbbd02c2cc51ff7059765ed9821957d82bb4d9";
        let query = encode_query(&[
            ("symbol", "BTCUSDT"),
            ("side", "BUY"),
            ("type", "LIMIT"),
            ("quantity", "1"),
            ("price", "9000"),
            ("timeInForce", "GTC"),
            ("recvWindow", "5000"),
            ("timestamp", "1591702613943"),
        ]);
        assert_eq!(
            query,
            "symbol=BTCUSDT&side=BUY&type=LIMIT&quantity=1&price=9000&timeInForce=GTC\
             &recvWindow=5000&timestamp=1591702613943"
        );
        assert_eq!(
            hmac_sha256_hex(secret, &query),
            "3c661234138461fcc7a7d8746c6558c9842d4e10870d2ecbedf7777cad694af9"
        );
    }

    /// Encodes like `urlencode(quote_via=quote)` and refuses unsafe plain
    /// parameters.
    #[test]
    fn queries_encode_and_refuse() {
        assert_eq!(encode_query(&[("a b", "x/y~")]), "a%20b=x%2Fy~");
        assert_eq!(encode_query(&[("é", "1")]), "%C3%A9=1");
        assert_eq!(
            plain_query("bitget", &[("a", "B-1._~"), ("b", "")]).unwrap(),
            "a=B-1._~&b="
        );
        for (name, value) in [("symbol", "BTC USDT"), ("x&y", "1"), ("q", "1=1")] {
            let err = plain_query("mexc", &[(name, value)]).unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed);
            assert!(err.message.starts_with("mexc: query parameter"));
        }
    }
}
