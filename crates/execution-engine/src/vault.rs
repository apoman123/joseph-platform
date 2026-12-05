// SPDX-License-Identifier: AGPL-3.0-only
//! AES-256-GCM envelope encryption of venue credentials, byte-compatible
//! with the Python `adapters/vault.py` (`AesGcmVault`).
//!
//! Envelope (all values strings, binary as URL-safe base64 with padding):
//!
//! | Field | Value |
//! | --- | --- |
//! | `v` | `"1"` |
//! | `alg` | `"AES-256-GCM"` |
//! | `key_id` | id of the master key (default `local-1`) |
//! | `wrapped_key` | the 32-byte data key sealed under the master key with the key id (UTF-8) as associated data, ciphertext then 16-byte tag |
//! | `wrap_nonce` | 12-byte nonce of the wrap |
//! | `nonce` | 12-byte nonce of the payload |
//! | `ciphertext` | the fields as `json.dumps(fields, sort_keys=True)` (UTF-8), sealed under the data key without associated data |
//!
//! There is no key derivation: the master key is the raw 32 bytes of
//! `JOSEPH_VAULT_MASTER_KEY` (standard Base64). Every opening failure is the
//! same `FORBIDDEN` error that says nothing about its cause, and every
//! plaintext value is registered with [`crate::redact`] before it can reach
//! a log line.

use std::collections::BTreeMap;

use data_encoding::BASE64URL;
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{CredentialVault, PortResult};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;

use crate::redact;
use crate::storage::python_json;

/// Envelope format version.
pub const VERSION: &str = "1";
/// Algorithm label stored in envelopes.
pub const ALGORITHM: &str = "AES-256-GCM";
/// Default master key id (Python's default).
pub const DEFAULT_KEY_ID: &str = "local-1";
/// Length of the master and data keys.
pub const KEY_LEN: usize = 32;

/// Failure to build a vault.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum VaultError {
    /// The master key is not 32 bytes.
    #[error("master key must be 32 bytes")]
    KeyLength,
    /// The operating system's random source failed.
    #[error("random source unavailable")]
    Random,
}

/// The fixed random inputs of one seal: data key and both nonces.
#[derive(Clone, PartialEq, Eq)]
pub struct SealInputs {
    /// Fresh 256-bit data key.
    pub data_key: [u8; KEY_LEN],
    /// Nonce of the payload encryption.
    pub nonce: [u8; NONCE_LEN],
    /// Nonce of the data key wrap.
    pub wrap_nonce: [u8; NONCE_LEN],
}

impl std::fmt::Debug for SealInputs {
    /// Writes the nonces but never the data key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealInputs")
            .field("data_key", &"[REDACTED]")
            .field("nonce", &self.nonce)
            .field("wrap_nonce", &self.wrap_nonce)
            .finish()
    }
}

/// Credential vault implementing the core's `CredentialVault` port.
pub struct AesGcmVault {
    /// The key-encryption key.
    kek: LessSafeKey,
    /// Identifier of the master key (bound as associated data).
    key_id: String,
    /// Random source for data keys and nonces.
    random: SystemRandom,
}

impl std::fmt::Debug for AesGcmVault {
    /// Writes the key id without key material.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AesGcmVault(key_id={:?}, key=[REDACTED])", self.key_id)
    }
}

/// Returns the uniform opening failure.
fn forbidden() -> ExecutionError {
    ExecutionError::new(
        ErrorCode::Forbidden,
        "credential envelope failed authentication",
    )
}

/// Builds an AES-256-GCM key from `bytes`.
fn aead_key(bytes: &[u8]) -> Option<LessSafeKey> {
    UnboundKey::new(&AES_256_GCM, bytes)
        .ok()
        .map(LessSafeKey::new)
}

/// Seals `plaintext` under `key` with `nonce` and `aad`: ciphertext || tag.
fn seal(
    key: &LessSafeKey,
    nonce: [u8; NONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Option<Vec<u8>> {
    let mut buffer = plaintext.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(aad),
        &mut buffer,
    )
    .ok()?;
    Some(buffer)
}

/// Opens `sealed` (ciphertext || tag) under `key` with `nonce` and `aad`.
fn open(key: &LessSafeKey, nonce: &[u8], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut buffer = sealed.to_vec();
    let plain = key.open_in_place(nonce, Aad::from(aad), &mut buffer).ok()?;
    Some(plain.to_vec())
}

/// Returns the field `name` of `envelope` decoded from URL-safe base64.
fn field(envelope: &BTreeMap<String, String>, name: &str) -> Option<Vec<u8>> {
    BASE64URL.decode(envelope.get(name)?.as_bytes()).ok()
}

/// Converts a decoded JSON value to text as Python's `str()` does.
fn python_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Null => "None".to_owned(),
        other => other.to_string(),
    }
}

impl AesGcmVault {
    /// Builds a vault over the 32-byte `master_key` named `key_id`.
    ///
    /// # Errors
    ///
    /// [`VaultError::KeyLength`] when the key is not 32 bytes.
    pub fn new(master_key: &[u8], key_id: &str) -> Result<Self, VaultError> {
        if master_key.len() != KEY_LEN {
            return Err(VaultError::KeyLength);
        }
        let kek = aead_key(master_key).ok_or(VaultError::KeyLength)?;
        Ok(Self {
            kek,
            key_id: key_id.to_owned(),
            random: SystemRandom::new(),
        })
    }

    /// Returns the master key id.
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// Draws a fresh data key and both nonces.
    ///
    /// # Errors
    ///
    /// [`VaultError::Random`] when the random source fails.
    pub fn fresh_inputs(&self) -> Result<SealInputs, VaultError> {
        let mut inputs = SealInputs {
            data_key: [0; KEY_LEN],
            nonce: [0; NONCE_LEN],
            wrap_nonce: [0; NONCE_LEN],
        };
        self.random
            .fill(&mut inputs.data_key)
            .map_err(|_| VaultError::Random)?;
        self.random
            .fill(&mut inputs.nonce)
            .map_err(|_| VaultError::Random)?;
        self.random
            .fill(&mut inputs.wrap_nonce)
            .map_err(|_| VaultError::Random)?;
        Ok(inputs)
    }

    /// Seals `secret` with the given random `inputs` (deterministic; the
    /// cross-language vectors use it). Every plaintext value is registered
    /// for log redaction first.
    ///
    /// # Errors
    ///
    /// `INTERNAL` when encryption fails.
    pub fn seal_with(
        &self,
        secret: &BTreeMap<String, String>,
        inputs: &SealInputs,
    ) -> PortResult<BTreeMap<String, String>> {
        for value in secret.values() {
            redact::register(value);
        }
        let internal = || ExecutionError::new(ErrorCode::Internal, "credential sealing failed");
        let body = Value::Object(
            secret
                .iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect(),
        );
        let plaintext = python_json(&body);
        let data_key = aead_key(&inputs.data_key).ok_or_else(internal)?;
        let ciphertext =
            seal(&data_key, inputs.nonce, b"", plaintext.as_bytes()).ok_or_else(internal)?;
        let wrapped = seal(
            &self.kek,
            inputs.wrap_nonce,
            self.key_id.as_bytes(),
            &inputs.data_key,
        )
        .ok_or_else(internal)?;
        Ok(BTreeMap::from([
            ("v".to_owned(), VERSION.to_owned()),
            ("alg".to_owned(), ALGORITHM.to_owned()),
            ("key_id".to_owned(), self.key_id.clone()),
            ("wrapped_key".to_owned(), BASE64URL.encode(&wrapped)),
            (
                "wrap_nonce".to_owned(),
                BASE64URL.encode(&inputs.wrap_nonce),
            ),
            ("nonce".to_owned(), BASE64URL.encode(&inputs.nonce)),
            ("ciphertext".to_owned(), BASE64URL.encode(&ciphertext)),
        ]))
    }
}

impl CredentialVault for AesGcmVault {
    /// Seals `secret` under a fresh data key and fresh nonces.
    fn seal(&self, secret: &BTreeMap<String, String>) -> PortResult<BTreeMap<String, String>> {
        let inputs = self.fresh_inputs().map_err(|err| {
            ExecutionError::new(
                ErrorCode::Internal,
                format!("credential sealing failed: {err}"),
            )
        })?;
        self.seal_with(secret, &inputs)
    }

    /// Opens `envelope`; like Python, the envelope's own `key_id` is the
    /// associated data and `v`/`alg` are not checked. Opened values are
    /// registered for log redaction.
    fn open(&self, envelope: &BTreeMap<String, String>) -> PortResult<BTreeMap<String, String>> {
        let key_id = envelope.get("key_id").ok_or_else(forbidden)?;
        let wrap_nonce = field(envelope, "wrap_nonce").ok_or_else(forbidden)?;
        let wrapped = field(envelope, "wrapped_key").ok_or_else(forbidden)?;
        let nonce = field(envelope, "nonce").ok_or_else(forbidden)?;
        let ciphertext = field(envelope, "ciphertext").ok_or_else(forbidden)?;
        let data_key =
            open(&self.kek, &wrap_nonce, key_id.as_bytes(), &wrapped).ok_or_else(forbidden)?;
        let key = aead_key(&data_key).ok_or_else(forbidden)?;
        let plaintext = open(&key, &nonce, b"", &ciphertext).ok_or_else(forbidden)?;
        let fields: Value = serde_json::from_slice(&plaintext).map_err(|_| forbidden())?;
        let Value::Object(map) = fields else {
            return Err(forbidden());
        };
        let result: BTreeMap<String, String> = map
            .iter()
            .map(|(k, v)| (k.clone(), python_str(v)))
            .collect();
        for value in result.values() {
            redact::register(value);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a vault over the test key `k` * 32.
    fn vault() -> AesGcmVault {
        AesGcmVault::new(&[b'k'; KEY_LEN], DEFAULT_KEY_ID).unwrap()
    }

    /// Returns the secret fields of the tests.
    fn secret() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("api_key".to_owned(), "ak-test-0001".to_owned()),
            ("api_secret".to_owned(), "sk-test-0002".to_owned()),
        ])
    }

    /// Checks seal/open round trips and fresh randomness per seal.
    #[test]
    fn round_trips_with_fresh_nonces() {
        let v = vault();
        let a = v.seal(&secret()).unwrap();
        let b = v.seal(&secret()).unwrap();
        assert_ne!(a["ciphertext"], b["ciphertext"]);
        assert_eq!(v.open(&a).unwrap(), secret());
        assert_eq!(a["v"], "1");
        assert_eq!(a["alg"], "AES-256-GCM");
        assert!(!a.values().any(|x| x.contains("sk-test-0002")));
    }

    /// Checks that tampering, a wrong key and a renamed key id fail alike.
    #[test]
    fn failures_are_uniform_forbidden() {
        let v = vault();
        let sealed = v.seal(&secret()).unwrap();
        let other = AesGcmVault::new(&[b'x'; KEY_LEN], DEFAULT_KEY_ID).unwrap();
        let mut renamed = sealed.clone();
        renamed.insert("key_id".into(), "local-2".into());
        let mut tampered = sealed.clone();
        let mut text = tampered["ciphertext"].clone().into_bytes();
        text[2] = if text[2] == b'A' { b'B' } else { b'A' };
        tampered.insert("ciphertext".into(), String::from_utf8(text).unwrap());
        let mut missing = sealed.clone();
        missing.remove("nonce");
        for (vault, envelope) in [
            (&other, &sealed),
            (&v, &renamed),
            (&v, &tampered),
            (&v, &missing),
        ] {
            let err = vault.open(envelope).unwrap_err();
            assert_eq!(err.code, ErrorCode::Forbidden);
            assert_eq!(err.message, "credential envelope failed authentication");
        }
    }

    /// Checks key length validation and that Debug hides key material.
    #[test]
    fn rejects_short_keys_and_hides_material() {
        assert_eq!(
            AesGcmVault::new(b"short", DEFAULT_KEY_ID).unwrap_err(),
            VaultError::KeyLength
        );
        assert_eq!(
            format!("{:?}", vault()),
            "AesGcmVault(key_id=\"local-1\", key=[REDACTED])"
        );
    }
}
