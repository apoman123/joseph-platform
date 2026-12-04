// SPDX-License-Identifier: AGPL-3.0-only
//! RFC 6238 TOTP codes (30-second steps, six digits, SHA-1) for step-up.

use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use sha1::Sha1;

/// Returns the TOTP code of the base32 `secret_b32` at `at_ms`, or `None`
/// when the secret is not base32.
pub fn totp(secret_b32: &str, at_ms: i64) -> Option<String> {
    let key = BASE32_NOPAD
        .decode(secret_b32.trim_end_matches('=').as_bytes())
        .ok()?;
    let counter = u64::try_from(at_ms / 1000 / 30).ok()?;
    let mut mac = Hmac::<Sha1>::new_from_slice(&key).ok()?;
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[digest.len() - 1] & 0x0F);
    let window: [u8; 4] = digest[offset..offset + 4].try_into().ok()?;
    let value = u32::from_be_bytes(window) & 0x7FFF_FFFF;
    Some(format!("{:06}", value % 1_000_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the RFC 6238 SHA-1 test vectors (secret "12345678901234567890").
    #[test]
    fn matches_rfc_6238_vectors() {
        let secret = BASE32_NOPAD.encode(b"12345678901234567890");
        // The RFC lists eight digits; six digits are the last six.
        assert_eq!(totp(&secret, 59_000).as_deref(), Some("287082"));
        assert_eq!(totp(&secret, 1_111_111_109_000).as_deref(), Some("081804"));
        assert_eq!(totp(&secret, 20_000_000_000_000).as_deref(), Some("353130"));
    }

    /// Checks that a non-base32 secret yields no code.
    #[test]
    fn rejects_bad_secrets() {
        assert_eq!(totp("not base32!", 0), None);
    }
}
