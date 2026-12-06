// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Venue credentials for live adapters (port of `credentials.py`).
//!
//! Accounts store credentials as a vault envelope referenced by
//! `Account.credential_id`; live adapters read them per call through a
//! [`CredentialSource`] and never persist, log or echo them:
//! [`VenueCredentials`] redacts every value in `Debug`.
//!
//! Field names per venue (all values are strings):
//!
//! * `binance` / `mexc`: `api_key`, `api_secret`.
//! * `bitget`: `api_key`, `api_secret`, `passphrase`.
//! * `hyperliquid`: `agent_private_key`, `account_address`.
//! * `lighter`: `api_private_key`, `account_index`, `api_key_index`.
//!
//! Every venue also accepts `environment`: `testnet` (aliases `demo`,
//! `sandbox`, `paper`) or `mainnet` (aliases `live`, `production`, empty).
//! Without it the deployment's default for the venue applies.

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::PortResult;

/// Name of the environment field.
pub const ENVIRONMENT_FIELD: &str = "environment";
/// Spellings of the test environment (lowercased and stripped).
const SANDBOX_NAMES: &[&str] = &["testnet", "demo", "sandbox", "paper"];
/// Spellings of the real market (lowercased and stripped).
const MAINNET_NAMES: &[&str] = &["mainnet", "live", "production", ""];

/// Decrypted credential fields of one account (never logged).
#[derive(Clone, PartialEq, Eq)]
pub struct VenueCredentials {
    /// Plaintext fields without `environment`.
    fields: BTreeMap<String, String>,
    /// Requested environment: `Some(true)` testnet, `Some(false)` mainnet,
    /// `None` when the account does not say.
    pub sandbox: Option<bool>,
}

impl std::fmt::Debug for VenueCredentials {
    /// Lists field names only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "VenueCredentials(fields={:?}, sandbox={:?}, values=[REDACTED])",
            self.fields.keys().collect::<Vec<_>>(),
            self.sandbox
        )
    }
}

impl VenueCredentials {
    /// Returns credentials of `fields` (without `environment`) and
    /// `sandbox`.
    pub fn new(fields: BTreeMap<String, String>, sandbox: Option<bool>) -> Self {
        Self { fields, sandbox }
    }

    /// Returns field `name` stripped of surrounding whitespace, or `""`.
    pub fn get(&self, name: &str) -> String {
        self.fields
            .get(name)
            .map_or_else(String::new, |v| v.trim().to_owned())
    }

    /// Lists the `required` fields that are absent or empty, in order
    /// (names only, never values).
    pub fn missing(&self, required: &[&str]) -> Vec<String> {
        required
            .iter()
            .filter(|name| self.get(name).is_empty())
            .map(|name| (*name).to_owned())
            .collect()
    }

    /// Returns a process-local hash of the field names and values used to
    /// rebuild cached sessions (never persisted).
    ///
    /// Like Python's, it covers the fields only, not `environment`.
    pub fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.fields.hash(&mut hasher);
        hasher.finish()
    }
}

/// Builds credentials from `fields`, interpreting `environment`.
///
/// # Errors
///
/// `VALIDATION_FAILED` for an unknown environment.
pub fn from_fields(fields: &BTreeMap<String, String>) -> PortResult<VenueCredentials> {
    let sandbox = match fields.get(ENVIRONMENT_FIELD) {
        None => None,
        Some(raw) => {
            let name = raw.trim().to_lowercase();
            if SANDBOX_NAMES.contains(&name.as_str()) {
                Some(true)
            } else if MAINNET_NAMES.contains(&name.as_str()) {
                Some(false)
            } else {
                return Err(ExecutionError::new(
                    ErrorCode::ValidationFailed,
                    "environment must be mainnet or testnet",
                ));
            }
        }
    };
    let values = fields
        .iter()
        .filter(|(k, _)| k.as_str() != ENVIRONMENT_FIELD)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Ok(VenueCredentials::new(values, sandbox))
}

/// Loads the credentials of an account.
pub trait CredentialSource: Send + Sync {
    /// Loads the credentials of `account_id`; `None` when it has none.
    ///
    /// # Errors
    ///
    /// `FORBIDDEN` when an envelope fails authentication,
    /// `VALIDATION_FAILED` for an unknown environment, or a storage error.
    fn load(&self, account_id: &str) -> PortResult<Option<VenueCredentials>>;
}

/// A source without credentials: every adapter stays fail-closed.
#[derive(Debug, Default)]
pub struct NoCredentials;

impl CredentialSource for NoCredentials {
    /// Returns `None`.
    fn load(&self, _account_id: &str) -> PortResult<Option<VenueCredentials>> {
        Ok(None)
    }
}

/// Fixed credential fields per account id (tests and sandbox runs).
#[derive(Default)]
pub struct StaticCredentials {
    /// Plaintext fields by account id.
    by_account: BTreeMap<String, BTreeMap<String, String>>,
}

impl std::fmt::Debug for StaticCredentials {
    /// Lists account ids only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "StaticCredentials(accounts={:?})",
            self.by_account.keys().collect::<Vec<_>>()
        )
    }
}

impl StaticCredentials {
    /// Returns a source serving `by_account` (fields by account id).
    pub fn new(by_account: BTreeMap<String, BTreeMap<String, String>>) -> Self {
        Self { by_account }
    }

    /// Returns a source serving `fields` for `account_id` only.
    pub fn single(account_id: &str, fields: &[(&str, &str)]) -> Self {
        let fields = fields
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Self::new(BTreeMap::from([(account_id.to_owned(), fields)]))
    }
}

impl CredentialSource for StaticCredentials {
    /// Returns the credentials of `account_id`, `None` for unknown ids.
    fn load(&self, account_id: &str) -> PortResult<Option<VenueCredentials>> {
        self.by_account.get(account_id).map(from_fields).transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Redacts values and parses the environment field.
    #[test]
    fn redacts_and_parses_environment() {
        let source = StaticCredentials::single(
            "a",
            &[
                ("api_key", " k "),
                ("api_secret", "s3cr3t"),
                ("environment", " Demo "),
            ],
        );
        let creds = source.load("a").unwrap().unwrap();
        assert_eq!(creds.sandbox, Some(true));
        assert_eq!(creds.get("api_key"), "k");
        assert!(!format!("{creds:?}").contains("s3cr3t"));
        assert_eq!(
            creds.missing(&["api_key", "passphrase"]),
            vec!["passphrase"]
        );
        assert!(source.load("b").unwrap().is_none());
        let bad = StaticCredentials::single("a", &[("environment", "moon")]);
        assert_eq!(bad.load("a").unwrap_err().code, ErrorCode::ValidationFailed);
        let live =
            from_fields(&BTreeMap::from([("environment".to_owned(), String::new())])).unwrap();
        assert_eq!(live.sandbox, Some(false));
        assert_ne!(creds.fingerprint(), live.fingerprint());
    }
}
