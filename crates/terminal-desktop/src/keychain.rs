// SPDX-License-Identifier: AGPL-3.0-only
//! Session tokens in the OS keychain, never on disk in plain text.
//!
//! The Terminal signs in to a Market and an Execution service and receives a
//! session token from each. The desktop shell keeps those tokens only in the
//! operating system's credential store: the macOS Keychain, the Windows
//! Credential Manager, or the freedesktop Secret Service (GNOME Keyring,
//! KWallet) on Linux, through the [`keyring`] crate ([`OsKeychain`]). Tests
//! and headless runs use [`MemoryStore`]. Both sit behind [`SecretStore`],
//! and [`SessionVault`] adds the naming and validation rules on top.
//!
//! Entries are named `<kind>@<origin>` under the service
//! [`KEYCHAIN_SERVICE`], for example `market@https://joseph.example`, so the
//! tokens of two deployments never mix. Token values are held in
//! [`zeroize::Zeroizing`] buffers and [`SessionToken`]'s `Debug` output is
//! redacted, so a token does not end up in a log by accident.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Mutex, PoisonError};

use thiserror::Error;
use url::Url;
use zeroize::Zeroizing;

/// The keychain service name every Joseph desktop entry is stored under.
pub const KEYCHAIN_SERVICE: &str = "dev.joseph.terminal";

/// The largest token accepted, in bytes. Windows Credential Manager stores
/// at most 2560 bytes per credential, so every platform uses that limit.
pub const MAX_TOKEN_BYTES: usize = 2560;

/// Which service a session token belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// The Market service (market data, scripts, alerts).
    Market,
    /// The Execution service (orders, positions, broker accounts).
    Execution,
}

impl SessionKind {
    /// Returns the stable id of `self` used in keychain entry names.
    pub const fn id(self) -> &'static str {
        match self {
            SessionKind::Market => "market",
            SessionKind::Execution => "execution",
        }
    }
}

/// Why a keychain operation failed.
#[derive(Debug, Error)]
pub enum KeychainError {
    /// Reports that no OS credential store could be reached (for example no
    /// Secret Service on a headless Linux session).
    #[error("the OS keychain is unavailable: {0}")]
    Unavailable(String),
    /// Reports that the credential store refused or failed the operation.
    #[error("the OS keychain refused the operation: {0}")]
    Store(String),
    /// Reports a token longer than [`MAX_TOKEN_BYTES`].
    #[error("the session token is {len} bytes; at most {max} are stored")]
    TooLarge {
        /// Holds the token length in bytes.
        len: usize,
        /// Holds the limit in bytes.
        max: usize,
    },
    /// Reports an empty token or one with whitespace or control characters,
    /// which no bearer token contains.
    #[error("the session token is empty or contains whitespace or control characters")]
    InvalidToken,
    /// Reports an origin that is not an `http` or `https` URL.
    #[error("`{0}` is not an http(s) origin")]
    InvalidOrigin(String),
}

/// A secret value whose `Debug` output is redacted and whose memory is
/// cleared on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken(Zeroizing<String>);

impl SessionToken {
    /// Wraps `value` after checking it is a plausible bearer token: nonempty,
    /// at most [`MAX_TOKEN_BYTES`] long, with no whitespace or control
    /// characters.
    ///
    /// # Errors
    ///
    /// Returns [`KeychainError::TooLarge`] or [`KeychainError::InvalidToken`].
    pub fn new(value: impl Into<String>) -> Result<SessionToken, KeychainError> {
        let value = Zeroizing::new(value.into());
        if value.len() > MAX_TOKEN_BYTES {
            return Err(KeychainError::TooLarge {
                len: value.len(),
                max: MAX_TOKEN_BYTES,
            });
        }
        if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(KeychainError::InvalidToken);
        }
        Ok(SessionToken(value))
    }

    /// Returns the token text of `self`, for the one place that sends it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SessionToken {
    /// Writes a fixed placeholder instead of the token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken(<redacted>)")
    }
}

/// A credential store keyed by account name under one service.
pub trait SecretStore: Send + Sync {
    /// Returns the secret stored for `account`, or `None` when there is none.
    ///
    /// # Errors
    ///
    /// Returns a [`KeychainError`] when the store cannot be read.
    fn read(&self, account: &str) -> Result<Option<Zeroizing<String>>, KeychainError>;

    /// Stores `secret` for `account`, replacing any previous value.
    ///
    /// # Errors
    ///
    /// Returns a [`KeychainError`] when the store cannot be written.
    fn write(&self, account: &str, secret: &str) -> Result<(), KeychainError>;

    /// Removes the secret of `account`; removing a missing one succeeds.
    ///
    /// # Errors
    ///
    /// Returns a [`KeychainError`] when the store cannot be written.
    fn delete(&self, account: &str) -> Result<(), KeychainError>;
}

/// A [`SecretStore`] in process memory, for tests and for sessions without
/// an OS keychain. Nothing survives the process.
#[derive(Default)]
pub struct MemoryStore {
    /// Holds the secrets by account name.
    entries: Mutex<HashMap<String, Zeroizing<String>>>,
}

impl MemoryStore {
    /// Returns an empty store.
    pub fn new() -> MemoryStore {
        MemoryStore::default()
    }
}

impl SecretStore for MemoryStore {
    /// Returns a copy of the secret of `account`.
    fn read(&self, account: &str) -> Result<Option<Zeroizing<String>>, KeychainError> {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(entries.get(account).cloned())
    }

    /// Stores `secret` for `account`.
    fn write(&self, account: &str, secret: &str) -> Result<(), KeychainError> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.insert(account.to_string(), Zeroizing::new(secret.to_string()));
        Ok(())
    }

    /// Removes the secret of `account`.
    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.remove(account);
        Ok(())
    }
}

/// The OS credential store, through the [`keyring`] crate.
#[derive(Clone, Debug)]
pub struct OsKeychain {
    /// Holds the service name entries are stored under.
    service: String,
}

impl OsKeychain {
    /// Returns the OS keychain under the service name `service`.
    pub fn new(service: impl Into<String>) -> OsKeychain {
        OsKeychain {
            service: service.into(),
        }
    }

    /// Opens the keychain entry of `account`.
    fn entry(&self, account: &str) -> Result<keyring::Entry, KeychainError> {
        keyring::Entry::new(&self.service, account).map_err(map_keyring_error)
    }
}

impl Default for OsKeychain {
    /// Returns the OS keychain under [`KEYCHAIN_SERVICE`].
    fn default() -> OsKeychain {
        OsKeychain::new(KEYCHAIN_SERVICE)
    }
}

/// Maps a [`keyring::Error`] to the store-independent error kind.
fn map_keyring_error(error: keyring::Error) -> KeychainError {
    match error {
        keyring::Error::PlatformFailure(_) | keyring::Error::NoStorageAccess(_) => {
            KeychainError::Unavailable(error.to_string())
        }
        other => KeychainError::Store(other.to_string()),
    }
}

impl SecretStore for OsKeychain {
    /// Reads the entry of `account`; a missing entry is `None`.
    fn read(&self, account: &str) -> Result<Option<Zeroizing<String>>, KeychainError> {
        match self.entry(account)?.get_password() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(map_keyring_error(error)),
        }
    }

    /// Writes the entry of `account`.
    fn write(&self, account: &str, secret: &str) -> Result<(), KeychainError> {
        self.entry(account)?
            .set_password(secret)
            .map_err(map_keyring_error)
    }

    /// Deletes the entry of `account`; a missing entry is not an error.
    fn delete(&self, account: &str) -> Result<(), KeychainError> {
        match self.entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(map_keyring_error(error)),
        }
    }
}

/// Session tokens of one desktop installation, stored in a [`SecretStore`].
pub struct SessionVault<S> {
    /// Holds the credential store.
    store: S,
}

impl<S: SecretStore> SessionVault<S> {
    /// Returns a vault over `store`.
    pub fn new(store: S) -> SessionVault<S> {
        SessionVault { store }
    }

    /// Returns the keychain account name for the `kind` token of the service
    /// at `origin`: `<kind>@<scheme://host[:port]>`.
    ///
    /// # Errors
    ///
    /// Returns [`KeychainError::InvalidOrigin`] when `origin` is not an
    /// `http`/`https` URL.
    pub fn account(kind: SessionKind, origin: &str) -> Result<String, KeychainError> {
        let url = Url::parse(origin).map_err(|_| KeychainError::InvalidOrigin(origin.into()))?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(KeychainError::InvalidOrigin(origin.into()));
        }
        Ok(format!(
            "{}@{}",
            kind.id(),
            url.origin().ascii_serialization()
        ))
    }

    /// Returns the stored `kind` token for `origin`, or `None`.
    ///
    /// # Errors
    ///
    /// Returns a [`KeychainError`] for a bad origin, an unreadable store, or
    /// a stored value that is not a valid token.
    pub fn token(
        &self,
        kind: SessionKind,
        origin: &str,
    ) -> Result<Option<SessionToken>, KeychainError> {
        let account = Self::account(kind, origin)?;
        match self.store.read(&account)? {
            Some(secret) => SessionToken::new(secret.as_str()).map(Some),
            None => Ok(None),
        }
    }

    /// Stores `token` as the `kind` token for `origin`.
    ///
    /// # Errors
    ///
    /// Returns a [`KeychainError`] for a bad origin or an unwritable store.
    pub fn store(
        &self,
        kind: SessionKind,
        origin: &str,
        token: &SessionToken,
    ) -> Result<(), KeychainError> {
        let account = Self::account(kind, origin)?;
        self.store.write(&account, token.expose())
    }

    /// Removes the `kind` token for `origin` (sign-out).
    ///
    /// # Errors
    ///
    /// Returns a [`KeychainError`] for a bad origin or an unwritable store.
    pub fn clear(&self, kind: SessionKind, origin: &str) -> Result<(), KeychainError> {
        let account = Self::account(kind, origin)?;
        self.store.delete(&account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Holds the origin the tests sign in to.
    const ORIGIN: &str = "https://joseph.example:8443/terminal?x=1";

    /// Checks the store, read and clear cycle for both token kinds.
    #[test]
    fn tokens_round_trip_per_kind() {
        let vault = SessionVault::new(MemoryStore::new());
        let market = SessionToken::new("m-123.abc").expect("valid token");
        let execution = SessionToken::new("e-456.def").expect("valid token");
        vault
            .store(SessionKind::Market, ORIGIN, &market)
            .expect("stores");
        vault
            .store(SessionKind::Execution, ORIGIN, &execution)
            .expect("stores");
        let read = vault.token(SessionKind::Market, ORIGIN).expect("reads");
        assert_eq!(read.as_ref().map(SessionToken::expose), Some("m-123.abc"));
        vault.clear(SessionKind::Market, ORIGIN).expect("clears");
        assert_eq!(
            vault.token(SessionKind::Market, ORIGIN).expect("reads"),
            None
        );
        let other = vault.token(SessionKind::Execution, ORIGIN).expect("reads");
        assert_eq!(other.as_ref().map(SessionToken::expose), Some("e-456.def"));
        vault
            .clear(SessionKind::Market, ORIGIN)
            .expect("clearing twice is fine");
    }

    /// Checks that entries are keyed by origin, ignoring path and query.
    #[test]
    fn accounts_are_keyed_by_origin() {
        let account = SessionVault::<MemoryStore>::account(SessionKind::Execution, ORIGIN);
        assert_eq!(
            account.expect("valid origin"),
            "execution@https://joseph.example:8443"
        );
        let vault = SessionVault::new(MemoryStore::new());
        let token = SessionToken::new("t").expect("valid token");
        vault
            .store(SessionKind::Market, "https://a.example", &token)
            .expect("stores");
        assert_eq!(
            vault
                .token(SessionKind::Market, "https://b.example")
                .expect("reads"),
            None
        );
        for bad in ["file:///etc/passwd", "not a url", "data:text/plain,x"] {
            assert!(matches!(
                SessionVault::<MemoryStore>::account(SessionKind::Market, bad),
                Err(KeychainError::InvalidOrigin(_))
            ));
        }
    }

    /// Checks token validation and that `Debug` never shows the value.
    #[test]
    fn tokens_are_validated_and_redacted() {
        assert!(matches!(
            SessionToken::new(""),
            Err(KeychainError::InvalidToken)
        ));
        assert!(matches!(
            SessionToken::new("a b"),
            Err(KeychainError::InvalidToken)
        ));
        assert!(matches!(
            SessionToken::new("a\nb"),
            Err(KeychainError::InvalidToken)
        ));
        assert!(matches!(
            SessionToken::new("x".repeat(MAX_TOKEN_BYTES + 1)),
            Err(KeychainError::TooLarge { .. })
        ));
        let token = SessionToken::new("secret-value").expect("valid token");
        assert!(!format!("{token:?}").contains("secret-value"));
    }

    /// Round-trips a token through the real OS keychain. Run by hand on a
    /// desktop session: `cargo test -p joseph-terminal-desktop -- --ignored`.
    #[test]
    #[ignore = "needs an unlocked OS keychain (Secret Service, Keychain or Credential Manager)"]
    fn os_keychain_round_trip() {
        let vault = SessionVault::new(OsKeychain::new("dev.joseph.terminal.test"));
        let origin = "https://keychain-test.joseph.invalid";
        let token = SessionToken::new("os-keychain-test-token").expect("valid token");
        vault
            .store(SessionKind::Market, origin, &token)
            .expect("stores in the OS keychain");
        let read = vault.token(SessionKind::Market, origin).expect("reads");
        assert_eq!(read, Some(token));
        vault.clear(SessionKind::Market, origin).expect("clears");
        assert_eq!(
            vault.token(SessionKind::Market, origin).expect("reads"),
            None
        );
    }
}
