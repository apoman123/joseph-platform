// SPDX-License-Identifier: AGPL-3.0-only
//! Provider credentials read from the environment or a secret file.
//!
//! A credential named `JOSEPH_X` comes from the variable itself or from the
//! file that `JOSEPH_X_FILE` names. A file is read again on every use, as the
//! Upstox token file is, so a rotated key needs no restart. Values are never
//! logged or formatted.

use joseph_market_core::MarketError;
use std::{fmt, path::PathBuf};
use tokio::io::AsyncReadExt;

/// Largest secret file accepted, in bytes.
const MAX_SECRET_BYTES: u64 = 16 * 1024;

/// A provider key held in memory or read from a secret file.
#[derive(Clone)]
pub enum Secret {
    /// Value taken from an environment variable.
    Value(String),
    /// Secret file read on every use.
    File(PathBuf),
}

impl fmt::Debug for Secret {
    /// Writes the credential kind without its value to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(_) => formatter.write_str("Secret::Value(***)"),
            Self::File(path) => write!(formatter, "Secret::File({})", path.display()),
        }
    }
}

impl Secret {
    /// Returns the credential named `name` from `lookup`, preferring a
    /// nonempty `name` value over the file named by `{name}_FILE`; None when
    /// neither is set.
    pub fn from_lookup(name: &str, lookup: impl Fn(&str) -> Option<String>) -> Option<Self> {
        if let Some(value) = lookup(name).map(|value| value.trim().to_owned())
            && !value.is_empty()
        {
            return Some(Self::Value(value));
        }
        lookup(&format!("{name}_FILE"))
            .filter(|path| !path.trim().is_empty())
            .map(|path| Self::File(PathBuf::from(path.trim())))
    }

    /// Returns the credential named `name` from the process environment.
    pub fn from_env(name: &str) -> Option<Self> {
        Self::from_lookup(name, |key| std::env::var(key).ok())
    }

    /// Returns the current value, reading a secret file of at most 16 KiB.
    /// An empty, oversized, unreadable or non-ASCII-graphic value returns
    /// NotConfigured with `missing` as the message.
    pub async fn read(&self, missing: &'static str) -> Result<String, MarketError> {
        let value = match self {
            Self::Value(value) => value.clone(),
            Self::File(path) => {
                let file = tokio::fs::File::open(path)
                    .await
                    .map_err(|_| MarketError::NotConfigured(missing))?;
                let mut bytes = Vec::new();
                file.take(MAX_SECRET_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .map_err(|_| MarketError::NotConfigured(missing))?;
                if bytes.len() as u64 > MAX_SECRET_BYTES {
                    return Err(MarketError::NotConfigured(missing));
                }
                String::from_utf8(bytes)
                    .map_err(|_| MarketError::NotConfigured(missing))?
                    .trim()
                    .to_owned()
            }
        };
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(MarketError::NotConfigured(missing));
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prefers a value, falls back to a file and rereads the file per use.
    #[tokio::test]
    async fn reads_values_and_rotating_files() {
        let lookup = |key: &str| match key {
            "JOSEPH_A" => Some(" key ".to_owned()),
            "JOSEPH_A_FILE" | "JOSEPH_B_FILE" => Some(
                std::env::temp_dir()
                    .join(format!("joseph-secret-{}", std::process::id()))
                    .display()
                    .to_string(),
            ),
            _ => None,
        };
        let value = Secret::from_lookup("JOSEPH_A", lookup).unwrap();
        assert_eq!(value.read("missing").await.unwrap(), "key");
        assert_eq!(format!("{value:?}"), "Secret::Value(***)");
        assert!(Secret::from_lookup("JOSEPH_C", lookup).is_none());
        let file = Secret::from_lookup("JOSEPH_B", lookup).unwrap();
        let path = std::env::temp_dir().join(format!("joseph-secret-{}", std::process::id()));
        tokio::fs::write(&path, "first\n").await.unwrap();
        assert_eq!(file.read("missing").await.unwrap(), "first");
        tokio::fs::write(&path, "second").await.unwrap();
        assert_eq!(file.read("missing").await.unwrap(), "second");
        tokio::fs::write(&path, "").await.unwrap();
        assert!(matches!(
            file.read("missing").await,
            Err(MarketError::NotConfigured("missing"))
        ));
        tokio::fs::remove_file(&path).await.unwrap();
        assert!(file.read("missing").await.is_err());
    }
}
