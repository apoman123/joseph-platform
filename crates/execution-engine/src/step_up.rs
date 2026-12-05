// SPDX-License-Identifier: AGPL-3.0-only
//! RFC 6238 TOTP step-up verifier for LIVE arming and AUTO_LIVE consent
//! (port of `adapters/step_up.py`).
//!
//! Without a configured secret every verification fails (fail closed).

use std::sync::Arc;

use data_encoding::{BASE32, Encoding};
use joseph_execution_core::ports::{Clock, StepUpVerifier};
use ring::hmac;

/// TOTP time step in milliseconds.
const STEP_MS: i64 = 30_000;

/// Returns a Base32 decoder that, like Python's `b32decode`, ignores the
/// unused trailing bits.
fn base32() -> Encoding {
    let mut spec = BASE32.specification();
    spec.check_trailing_bits = false;
    spec.encoding().unwrap_or_else(|_| BASE32.clone())
}

/// Computes the 6-digit TOTP code of `secret_b32` (case-insensitive,
/// padding optional) at `at_ms`: HMAC-SHA1 over the big-endian step
/// counter with RFC 4226 dynamic truncation. `None` for a malformed secret.
pub fn totp(secret_b32: &str, at_ms: i64) -> Option<String> {
    let mut text = secret_b32.to_ascii_uppercase();
    while !text.len().is_multiple_of(8) {
        text.push('=');
    }
    let key_bytes = base32().decode(text.as_bytes()).ok()?;
    let counter = u64::try_from(at_ms.div_euclid(1_000).div_euclid(STEP_MS / 1_000)).ok()?;
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &key_bytes);
    let tag = hmac::sign(&key, &counter.to_be_bytes());
    let digest = tag.as_ref();
    let offset = usize::from(digest.last()? & 0x0f);
    let word: [u8; 4] = digest.get(offset..offset + 4)?.try_into().ok()?;
    let value = u32::from_be_bytes(word) & 0x7fff_ffff;
    Some(format!("{:06}", value % 1_000_000))
}

/// Compares `a` and `b` in time independent of where they differ.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Verifies 30-second TOTP codes with a +/- one step window.
pub struct TotpStepUpVerifier {
    /// Base32 shared secret; `None` fails every verification.
    secret: Option<String>,
    /// Time source.
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for TotpStepUpVerifier {
    /// Writes whether a secret is configured, never the secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TotpStepUpVerifier")
            .field("configured", &self.secret.is_some())
            .finish_non_exhaustive()
    }
}

impl TotpStepUpVerifier {
    /// Builds a verifier for `secret_b32` (empty or `None`: fail closed)
    /// reading time from `clock`.
    pub fn new(secret_b32: Option<&str>, clock: Arc<dyn Clock>) -> Self {
        Self {
            secret: secret_b32.filter(|s| !s.is_empty()).map(str::to_owned),
            clock,
        }
    }
}

impl StepUpVerifier for TotpStepUpVerifier {
    /// Checks `code` against the previous, current and next step; the user
    /// is ignored (this build has one shared secret).
    fn verify(&self, _user_id: &str, code: &str) -> bool {
        let Some(secret) = &self.secret else {
            return false;
        };
        if code.is_empty() || !code.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let now = self.clock.now_ms();
        let mut matched = false;
        for delta in [-1, 0, 1] {
            if let Some(expected) = totp(secret, now + delta * STEP_MS) {
                matched |= constant_time_eq(expected.as_bytes(), code.as_bytes());
            }
        }
        matched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_execution_core::memory::ManualClock;

    /// Checks the RFC 6238 SHA-1 vectors (8-digit codes truncated to 6).
    #[test]
    fn matches_rfc_6238_vectors() {
        // "12345678901234567890" in Base32.
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        assert_eq!(totp(secret, 59_000).as_deref(), Some("287082"));
        assert_eq!(totp(secret, 1_111_111_109_000).as_deref(), Some("081804"));
        assert_eq!(totp(secret, 1_234_567_890_000).as_deref(), Some("005924"));
        assert_eq!(
            totp(&secret.to_lowercase(), 59_000).as_deref(),
            Some("287082")
        );
    }

    /// Checks the window, non-digit codes and the fail-closed default.
    #[test]
    fn verifies_within_one_step_and_fails_closed() {
        let clock = Arc::new(ManualClock::new(1_795_000_000_000));
        let secret = "JBSWY3DPEHPK3PXP";
        let verifier = TotpStepUpVerifier::new(Some(secret), clock.clone());
        let now = totp(secret, 1_795_000_000_000).unwrap();
        let previous = totp(secret, 1_795_000_000_000 - STEP_MS).unwrap();
        assert!(verifier.verify("u", &now));
        assert!(verifier.verify("u", &previous));
        assert!(!verifier.verify("u", "12a456"));
        clock.advance(10 * STEP_MS);
        assert!(!verifier.verify("u", &now));
        let closed = TotpStepUpVerifier::new(None, clock);
        assert!(!closed.verify("u", "000000"));
    }
}
