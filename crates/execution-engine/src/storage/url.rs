// SPDX-License-Identifier: MIT
//! Translation of SQLx and SQLAlchemy database URLs into one connect target
//! (the same rules as `joseph-market-store`, so `JOSEPH_DATABASE_URL` values
//! of the Python service work unchanged).

use super::StorageError;
use std::path::{Path, PathBuf};

/// Database a URL selects, normalized for the SQLx `Any` driver.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Target {
    /// A private in-memory SQLite database.
    SqliteMemory,
    /// A SQLite database file at an absolute path.
    SqliteFile(PathBuf),
    /// A PostgreSQL server, as a `postgres://` URL.
    Postgres(String),
}

/// Slashes between the `sqlite:` scheme and a file path in the SQLx URL.
/// The `Any` driver parses the URL with `url::Url`, which rejects the
/// backslashes of a Windows path inside an authority ("invalid port
/// number"); the opaque `sqlite:C:\...` form parses and the SQLite
/// driver accepts it exactly like `sqlite://C:\...`.
#[cfg(windows)]
const SQLX_URL_SLASHES: &str = "";
/// Two slashes on every platform whose paths carry no backslashes.
#[cfg(not(windows))]
const SQLX_URL_SLASHES: &str = "//";

impl Target {
    /// Parses `url` in SQLAlchemy form (`sqlite:///relative`,
    /// `sqlite:////absolute`, `sqlite://`, `postgresql+driver://`) or SQLx
    /// form (`sqlite://relative`, `sqlite::memory:`, `postgres://`).
    /// Relative SQLite paths resolve against `cwd`.
    pub(crate) fn parse(url: &str, cwd: &Path) -> Result<Self, StorageError> {
        let url = url.trim();
        if matches!(
            url,
            "sqlite://"
                | "sqlite:"
                | "sqlite::memory:"
                | "sqlite://:memory:"
                | "sqlite:///:memory:"
        ) {
            return Ok(Self::SqliteMemory);
        }
        if let Some(rest) = url.strip_prefix("sqlite:") {
            let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
            if query.contains("mode=memory") {
                return Ok(Self::SqliteMemory);
            }
            // SQLAlchemy semantics, shared with the Python service's
            // `JOSEPH_DATABASE_URL`: `sqlite:///rel` is relative to the
            // working directory and `sqlite:////abs` is absolute.
            let path = if let Some(abs) = path.strip_prefix("////") {
                format!("/{abs}")
            } else if let Some(rel) = path.strip_prefix("///") {
                rel.to_owned()
            } else if let Some(rel) = path.strip_prefix("//") {
                rel.to_owned()
            } else {
                path.to_owned()
            };
            if path.is_empty() {
                return Err(StorageError::UnsupportedUrl);
            }
            let path = PathBuf::from(path);
            return Ok(Self::SqliteFile(if path.is_absolute() {
                path
            } else {
                cwd.join(path)
            }));
        }
        let (scheme, rest) = url.split_once("://").ok_or(StorageError::UnsupportedUrl)?;
        let base = scheme.split('+').next().unwrap_or(scheme);
        match base {
            "postgres" | "postgresql" if !rest.is_empty() => {
                Ok(Self::Postgres(format!("postgres://{rest}")))
            }
            _ => Err(StorageError::UnsupportedUrl),
        }
    }

    /// Returns the URL the SQLx `Any` driver connects with.
    pub(crate) fn sqlx_url(&self) -> String {
        match self {
            Self::SqliteMemory => "sqlite::memory:".to_owned(),
            Self::SqliteFile(path) => {
                let mut encoded = String::new();
                for ch in path.display().to_string().chars() {
                    match ch {
                        '%' => encoded.push_str("%25"),
                        ' ' => encoded.push_str("%20"),
                        '?' => encoded.push_str("%3F"),
                        '#' => encoded.push_str("%23"),
                        _ => encoded.push(ch),
                    }
                }
                format!("sqlite:{SQLX_URL_SLASHES}{encoded}?mode=rwc")
            }
            Self::Postgres(url) => url.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses `url` against a fixed working directory for the tests.
    fn parse(url: &str) -> Target {
        Target::parse(url, Path::new("/work")).unwrap()
    }

    /// Checks the in-memory spellings of both libraries.
    #[test]
    fn recognizes_in_memory_urls() {
        for url in ["sqlite://", "sqlite::memory:", "sqlite:///:memory:"] {
            assert_eq!(parse(url), Target::SqliteMemory, "{url}");
        }
    }

    /// Checks relative and absolute SQLite paths in SQLAlchemy and SQLx form.
    #[test]
    fn resolves_sqlite_paths() {
        assert_eq!(
            parse("sqlite:///./var/execution.db"),
            Target::SqliteFile(PathBuf::from("/work/./var/execution.db"))
        );
        assert_eq!(
            parse("sqlite:////tmp/execution.db"),
            Target::SqliteFile(PathBuf::from("/tmp/execution.db"))
        );
        assert_eq!(
            parse("sqlite:///tmp/execution.db"),
            Target::SqliteFile(PathBuf::from("/work/tmp/execution.db"))
        );
        assert_eq!(
            parse("sqlite://data/execution.db"),
            Target::SqliteFile(PathBuf::from("/work/data/execution.db"))
        );
    }

    /// Checks PostgreSQL schemes including a SQLAlchemy driver suffix.
    #[test]
    fn normalizes_postgres_schemes() {
        for url in [
            "postgres://u:p@h/db",
            "postgresql://u:p@h/db",
            "postgresql+psycopg://u:p@h/db",
        ] {
            assert_eq!(
                parse(url),
                Target::Postgres("postgres://u:p@h/db".into()),
                "{url}"
            );
        }
    }

    /// Checks that other schemes and empty paths are refused.
    #[test]
    fn rejects_unsupported_urls() {
        for url in ["mysql://h/db", "execution.db", "sqlite:///", "postgres://"] {
            assert!(Target::parse(url, Path::new("/w")).is_err(), "{url}");
        }
    }
}
