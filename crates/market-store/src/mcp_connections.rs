// SPDX-License-Identifier: MIT
//! Persistent, revocable MCP connection grants and the private resource
//! signing key: the port of the Python Market service's `joseph/mcp/auth.py`
//! tables (`mcp_connections` and `mcp_resource_keys`), created by the shared
//! baseline migration so either service reads a database the other wrote.
//!
//! Only identifiers and permissions are stored, never bearer strings: the
//! issued HS256 credential is shown once at creation and the signing key is
//! private persisted material. Every statement binds `$N` placeholders, the
//! dialect-neutral form both SQLite and PostgreSQL accept; the SQLite-only
//! `?` form broke the compose stack's PostgreSQL handover at startup.

use crate::url::Target;
use sqlx::{
    AnyPool, Executor,
    any::{AnyPoolOptions, install_default_drivers},
};
use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, Once},
    time::Duration,
};

/// Row name of the persisted resource signing key (Python `auth.py`).
const SIGNING_KEY_ROW: &str = "resource-signing";
/// Connections kept for a file or server database, as the engine store.
const MAX_CONNECTIONS: u32 = 8;
/// How long a SQLite writer waits for another writer, as in the engine
/// store.
const SQLITE_BUSY_TIMEOUT_MS: u32 = 10_000;

/// One `mcp_connections` row as stored: the scopes stay the
/// space-separated text and the bearer string is never stored.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectionRecord {
    /// Opaque grant identifier.
    pub connection_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Owning user.
    pub user_id: String,
    /// Human-readable connection name.
    pub name: String,
    /// Permissions as space-separated text.
    pub scopes: String,
    /// Expiration as UTC epoch seconds.
    pub expires_at: i64,
    /// Whether the grant was revoked.
    pub revoked: bool,
}

/// Future of a [`ConnectionStore`] call.
pub type McpStoreFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, McpStoreError>> + Send + 'a>>;

/// Failure of the connection storage, without connection details or
/// secrets.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum McpStoreError {
    /// The database could not be reached or the URL is unsupported.
    #[error("cannot connect to the mcp database: {0}")]
    Connect(String),
    /// A statement failed; the database text never carries credentials.
    #[error("mcp database statement failed: {0}")]
    Statement(String),
}

/// Port of the persisted MCP connection grants and the private resource
/// signing key, as [`SqlConnections`] implements it over the tables the
/// Python service created.
pub trait ConnectionStore: Send + Sync {
    /// Stores a new grant row.
    fn insert<'a>(&'a self, record: &'a ConnectionRecord) -> McpStoreFuture<'a, ()>;

    /// Lists the rows of `user_id` in `tenant_id` in the order the
    /// database returns them, as the Python `select` does.
    fn list<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
    ) -> McpStoreFuture<'a, Vec<ConnectionRecord>>;

    /// Sets the revocation flag of the owned grant; returns whether an
    /// owned row existed.
    fn revoke<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        connection_id: &'a str,
    ) -> McpStoreFuture<'a, bool>;

    /// Returns the stored resource signing key, if one was persisted.
    fn signing_key<'a>(&'a self) -> McpStoreFuture<'a, Option<String>>;

    /// Persists the generated resource signing key under
    /// [`SIGNING_KEY_ROW`].
    fn store_signing_key<'a>(&'a self, key: &'a str) -> McpStoreFuture<'a, ()>;
}

/// SQLx implementation of [`ConnectionStore`] over one pool of the same
/// database URL [`SqlStore`](crate::SqlStore) uses.
///
/// The tables come from the shared baseline migration; this store never
/// migrates. A SQLite URL must name a file or a server database: an
/// in-memory SQLite database belongs to one pool only, so a second pool
/// would not see the migrated tables.
#[derive(Clone)]
pub struct SqlConnections {
    /// Pool of the shared database.
    pool: AnyPool,
}

impl fmt::Debug for SqlConnections {
    /// Writes the store name without the connection URL, which may carry
    /// credentials.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SqlConnections")
    }
}

impl SqlConnections {
    /// Connects to the database named by `url` in SQLx or SQLAlchemy form.
    /// File SQLite databases and their parent directories are created when
    /// missing and use WAL with a 10 s busy timeout, like the Python
    /// service and the engine store.
    pub async fn connect(url: &str) -> Result<Self, McpStoreError> {
        static DRIVERS: Once = Once::new();
        DRIVERS.call_once(install_default_drivers);
        let cwd = std::env::current_dir().map_err(|err| {
            McpStoreError::Connect(format!("working directory unavailable: {err}"))
        })?;
        let target = Target::parse(url, &cwd)
            .map_err(|_| McpStoreError::Connect("unsupported database URL".to_owned()))?;
        let options = AnyPoolOptions::new();
        let pool = match &target {
            Target::SqliteMemory => {
                options
                    .max_connections(1)
                    .min_connections(1)
                    .idle_timeout(None)
                    .max_lifetime(None)
                    .connect(&target.sqlx_url())
                    .await
            }
            Target::SqliteFile(path) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| {
                        McpStoreError::Connect(format!("cannot create database directory: {err}"))
                    })?;
                }
                // SQLite treats an empty file as a new database.
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|err| {
                        McpStoreError::Connect(format!("cannot create database file: {err}"))
                    })?;
                options
                    .max_connections(MAX_CONNECTIONS)
                    .after_connect(|conn, _meta| {
                        Box::pin(async move {
                            conn.execute("PRAGMA journal_mode=WAL").await?;
                            conn.execute("PRAGMA synchronous=NORMAL").await?;
                            conn.execute(sqlx::AssertSqlSafe(format!(
                                "PRAGMA busy_timeout={SQLITE_BUSY_TIMEOUT_MS}"
                            )))
                            .await?;
                            Ok(())
                        })
                    })
                    .connect(&target.sqlx_url())
                    .await
            }
            Target::Postgres(_) => {
                options
                    .max_connections(MAX_CONNECTIONS)
                    .acquire_timeout(Duration::from_secs(10))
                    .connect(&target.sqlx_url())
                    .await
            }
        }
        .map_err(|err| McpStoreError::Connect(err.to_string()))?;
        Ok(Self { pool })
    }
}

impl ConnectionStore for SqlConnections {
    /// See [`ConnectionStore::insert`].
    fn insert<'a>(&'a self, record: &'a ConnectionRecord) -> McpStoreFuture<'a, ()> {
        Box::pin(async move {
            sqlx::query(
                "INSERT INTO mcp_connections (connection_id, tenant_id, user_id, name, scopes, \
                 expires_at, revoked) VALUES ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(&record.connection_id)
            .bind(&record.tenant_id)
            .bind(&record.user_id)
            .bind(&record.name)
            .bind(&record.scopes)
            .bind(record.expires_at)
            .bind(record.revoked)
            .execute(&self.pool)
            .await
            .map_err(statement_error)?;
            Ok(())
        })
    }

    /// See [`ConnectionStore::list`].
    fn list<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
    ) -> McpStoreFuture<'a, Vec<ConnectionRecord>> {
        Box::pin(async move {
            use sqlx::Row;
            let rows = sqlx::query(
                "SELECT connection_id, tenant_id, user_id, name, scopes, expires_at, \
                 CASE WHEN revoked THEN 1 ELSE 0 END AS revoked \
                 FROM mcp_connections WHERE tenant_id = $1 AND user_id = $2",
            )
            .bind(tenant_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(statement_error)?;
            rows.iter()
                .map(|row| {
                    Ok(ConnectionRecord {
                        connection_id: row.try_get("connection_id")?,
                        tenant_id: row.try_get("tenant_id")?,
                        user_id: row.try_get("user_id")?,
                        name: row.try_get("name")?,
                        scopes: row.try_get("scopes")?,
                        expires_at: row.try_get("expires_at")?,
                        // The `Any` driver cannot decode a SQLite BOOLEAN column
                        // and PostgreSQL has no integer boolean, so the query
                        // selects the flag as 0/1 integers, like the Market
                        // store reads `is_final`.
                        revoked: row.try_get::<i64, _>("revoked")? != 0,
                    })
                })
                .collect::<Result<Vec<_>, sqlx::Error>>()
                .map_err(statement_error)
        })
    }

    /// See [`ConnectionStore::revoke`].
    fn revoke<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        connection_id: &'a str,
    ) -> McpStoreFuture<'a, bool> {
        Box::pin(async move {
            let result = sqlx::query(
                "UPDATE mcp_connections SET revoked = $1 WHERE connection_id = $2 \
                 AND tenant_id = $3 AND user_id = $4",
            )
            .bind(true)
            .bind(connection_id)
            .bind(tenant_id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(statement_error)?;
            Ok(result.rows_affected() > 0)
        })
    }

    /// See [`ConnectionStore::signing_key`].
    fn signing_key<'a>(&'a self) -> McpStoreFuture<'a, Option<String>> {
        Box::pin(async move {
            use sqlx::Row;
            let row = sqlx::query("SELECT value FROM mcp_resource_keys WHERE name = $1")
                .bind(SIGNING_KEY_ROW)
                .fetch_optional(&self.pool)
                .await
                .map_err(statement_error)?;
            match row {
                Some(row) => Ok(Some(
                    row.try_get::<String, _>("value").map_err(statement_error)?,
                )),
                None => Ok(None),
            }
        })
    }

    /// See [`ConnectionStore::store_signing_key`].
    fn store_signing_key<'a>(&'a self, key: &'a str) -> McpStoreFuture<'a, ()> {
        Box::pin(async move {
            sqlx::query("INSERT INTO mcp_resource_keys (name, value) VALUES ($1, $2)")
                .bind(SIGNING_KEY_ROW)
                .bind(key)
                .execute(&self.pool)
                .await
                .map_err(|_| {
                    // The insert binds the secret; never print its text.
                    McpStoreError::Statement("cannot persist the mcp signing key".into())
                })?;
            Ok(())
        })
    }
}

/// In-memory [`ConnectionStore`] for tests and for engines without a
/// database; it mirrors the Python semantics without persistence.
#[derive(Clone, Default)]
pub struct MemoryConnections {
    /// Grant rows in insertion order.
    rows: Arc<Mutex<Vec<ConnectionRecord>>>,
    /// Persisted signing key slot.
    key: Arc<Mutex<Option<String>>>,
}

impl fmt::Debug for MemoryConnections {
    /// Writes the row count and whether a key is stored, without any
    /// secret.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rows = self.rows.lock().map(|rows| rows.len()).unwrap_or_default();
        let key_stored = self.key.lock().map(|key| key.is_some()).unwrap_or(false);
        formatter
            .debug_struct("MemoryConnections")
            .field("rows", &rows)
            .field("key_stored", &key_stored)
            .finish()
    }
}

impl ConnectionStore for MemoryConnections {
    /// See [`ConnectionStore::insert`].
    fn insert<'a>(&'a self, record: &'a ConnectionRecord) -> McpStoreFuture<'a, ()> {
        let rows = self.rows.clone();
        Box::pin(async move {
            rows.lock()
                .map(|mut rows| rows.push(record.clone()))
                .map_err(|_| McpStoreError::Statement("lock poisoned".into()))
        })
    }

    /// See [`ConnectionStore::list`].
    fn list<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
    ) -> McpStoreFuture<'a, Vec<ConnectionRecord>> {
        let rows = self.rows.clone();
        Box::pin(async move {
            rows.lock()
                .map(|rows| {
                    rows.iter()
                        .filter(|row| row.tenant_id == tenant_id && row.user_id == user_id)
                        .cloned()
                        .collect()
                })
                .map_err(|_| McpStoreError::Statement("lock poisoned".into()))
        })
    }

    /// See [`ConnectionStore::revoke`].
    fn revoke<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        connection_id: &'a str,
    ) -> McpStoreFuture<'a, bool> {
        let rows = self.rows.clone();
        Box::pin(async move {
            rows.lock()
                .map(|mut rows| {
                    let mut found = false;
                    for row in rows.iter_mut() {
                        if row.connection_id == connection_id
                            && row.tenant_id == tenant_id
                            && row.user_id == user_id
                        {
                            row.revoked = true;
                            found = true;
                        }
                    }
                    found
                })
                .map_err(|_| McpStoreError::Statement("lock poisoned".into()))
        })
    }

    /// See [`ConnectionStore::signing_key`].
    fn signing_key<'a>(&'a self) -> McpStoreFuture<'a, Option<String>> {
        let key = self.key.clone();
        Box::pin(async move {
            key.lock()
                .map(|key| key.clone())
                .map_err(|_| McpStoreError::Statement("lock poisoned".into()))
        })
    }

    /// See [`ConnectionStore::store_signing_key`].
    fn store_signing_key<'a>(&'a self, key: &'a str) -> McpStoreFuture<'a, ()> {
        let slot = self.key.clone();
        Box::pin(async move {
            slot.lock()
                .map(|mut slot| *slot = Some(key.to_owned()))
                .map_err(|_| McpStoreError::Statement("lock poisoned".into()))
        })
    }
}

/// Maps a sqlx failure to [`McpStoreError::Statement`].
fn statement_error(err: sqlx::Error) -> McpStoreError {
    McpStoreError::Statement(err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::url::Target;
    use std::path::PathBuf;

    /// Encodes the SQLite file URL in the opaque form every platform
    /// accepts and percent-encodes the unsafe path characters.
    #[test]
    fn encodes_sqlite_file_urls() {
        let path = if cfg!(windows) {
            PathBuf::from(r"C:\x\y.db")
        } else {
            PathBuf::from("/x/y.db")
        };
        let url = Target::SqliteFile(path).sqlx_url();
        assert!(url.starts_with("sqlite:"), "{url}");
        assert!(url.ends_with("?mode=rwc"), "{url}");
        assert!(url.contains("y.db"), "{url}");
        let url = Target::SqliteFile(PathBuf::from("a b?c.db")).sqlx_url();
        assert!(url.contains("a%20b%3Fc.db"), "{url}");
        assert_eq!(Target::SqliteMemory.sqlx_url(), "sqlite::memory:");
    }

    /// Refuses an unsupported URL with the store's plain message.
    #[tokio::test]
    async fn refuses_unsupported_urls() {
        let error = SqlConnections::connect("mysql://localhost/db")
            .await
            .unwrap_err();
        assert_eq!(
            error,
            McpStoreError::Connect("unsupported database URL".into())
        );
    }
}
