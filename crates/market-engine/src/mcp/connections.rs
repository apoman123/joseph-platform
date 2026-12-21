// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Persistent, revocable MCP credentials bound to one resource and user
//! identity: the port of the Python Market service's `joseph/mcp/auth.py`
//! (`ConnectionInput`, `ConnectionGrant`, `Authority`) and the
//! `connection_router` of `joseph/mcp/application.py`.
//!
//! Grants live in the `mcp_connections` and `mcp_resource_keys` tables the
//! Python service created (baseline migration), so either service reads a
//! database the other wrote. Issued bearer credentials are HS256 JWTs in
//! PyJWT's exact compact form; only their identifiers are stored, never the
//! bearer strings. A token is shown once at creation and never logged: the
//! `Debug` renderings here redact it and store failures are printed with
//! the signing key replaced by `***`, mirroring Python's
//! `redaction.register_secret`.

use super::{random_bytes, uuid4_bytes, uuid4_dashed};
use crate::api::{auth::Principal, error::V1Error};
use axum::http::StatusCode;
use ring::hmac;
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::{
    AnyPool, Executor,
    any::{AnyPoolOptions, install_default_drivers},
};
use std::{
    env,
    fmt::{self, Write as _},
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, Once},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Longest connection name, in characters (Python `max_length=120`).
pub const MAX_NAME: usize = 120;
/// Shortest credential lifetime, in seconds (Python `ge=60`).
pub const MIN_LIFETIME_S: i64 = 60;
/// Longest credential lifetime, in seconds (Python `le=2592000`).
pub const MAX_LIFETIME_S: i64 = 2_592_000;
/// Default credential lifetime, in seconds (Python `default=86400`).
pub const DEFAULT_LIFETIME_S: i64 = 86_400;
/// The canonical public MCP URL the Python settings default to.
pub const DEFAULT_RESOURCE: &str = "http://localhost:8000/mcp";

/// Row name of the persisted resource signing key.
const SIGNING_KEY_ROW: &str = "resource-signing";
/// How long a SQLite writer waits for another writer, as in the engine
/// store.
const SQLITE_BUSY_TIMEOUT_MS: u64 = 10_000;
/// Slashes of the SQLx SQLite URL: the opaque `sqlite:C:\...` form parses
/// with `url::Url` on Windows, where the two-slash form rejects drive
/// letters; every platform accepts the opaque form identically.
#[cfg(windows)]
const SQLX_URL_SLASHES: &str = "";
/// Slashes of the SQLx SQLite URL on non-Windows hosts.
#[cfg(not(windows))]
const SQLX_URL_SLASHES: &str = "//";

/// An explicit user-created MCP automation permission grant
/// (`ConnectionInput`, pydantic `extra="forbid", strict=True`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectionInput {
    /// Human-readable connection name, 1 to 120 characters.
    pub name: String,
    /// Allows changes to private user data and notification destinations.
    pub write: bool,
    /// Allows trading operations in addition to all existing broker gates.
    pub trade: bool,
    /// Lifetime in seconds, one minute through thirty days.
    pub lifetime_s: i64,
}

impl ConnectionInput {
    /// Applies the pydantic model's strict field checks to the decoded
    /// request body, collecting every violation in Python's order: the
    /// fields in definition order, then the forbidden extras. Returns 422
    /// `VALIDATION_FAILED` with one `body.<field>` entry per error.
    pub fn parse(body: &Map<String, Value>) -> Result<Self, V1Error> {
        let mut errors: Vec<(String, String)> = Vec::new();
        let name = match body.get("name") {
            None => {
                errors.push(("body.name".into(), "Field required".into()));
                None
            }
            Some(Value::String(text)) => {
                let length = text.chars().count();
                if length < 1 {
                    errors.push((
                        "body.name".into(),
                        "String should have at least 1 character".into(),
                    ));
                    None
                } else if length > MAX_NAME {
                    errors.push((
                        "body.name".into(),
                        format!("String should have at most {MAX_NAME} characters"),
                    ));
                    None
                } else {
                    Some(text.clone())
                }
            }
            Some(_) => {
                errors.push(("body.name".into(), "Input should be a valid string".into()));
                None
            }
        };
        let mut flag = |field: &str, value: Option<&Value>| match value {
            None => false,
            Some(Value::Bool(granted)) => *granted,
            Some(_) => {
                errors.push((
                    format!("body.{field}"),
                    "Input should be a valid boolean".into(),
                ));
                false
            }
        };
        let write = flag("write", body.get("write"));
        let trade = flag("trade", body.get("trade"));
        let lifetime_s = match body.get("lifetime_s") {
            None => DEFAULT_LIFETIME_S,
            Some(Value::Number(number)) if number.is_i64() || number.is_u64() => {
                // A u64 beyond i64 exceeds the upper bound like any large
                // integer would.
                let value = number.as_i64().unwrap_or(i64::MAX);
                if value < MIN_LIFETIME_S {
                    errors.push((
                        "body.lifetime_s".into(),
                        format!("Input should be greater than or equal to {MIN_LIFETIME_S}"),
                    ));
                    DEFAULT_LIFETIME_S
                } else if value > MAX_LIFETIME_S {
                    errors.push((
                        "body.lifetime_s".into(),
                        format!("Input should be less than or equal to {MAX_LIFETIME_S}"),
                    ));
                    DEFAULT_LIFETIME_S
                } else {
                    value
                }
            }
            Some(_) => {
                errors.push((
                    "body.lifetime_s".into(),
                    "Input should be a valid integer".into(),
                ));
                DEFAULT_LIFETIME_S
            }
        };
        for key in body.keys() {
            if !["name", "write", "trade", "lifetime_s"].contains(&key.as_str()) {
                errors.push((
                    format!("body.{key}"),
                    "Extra inputs are not permitted".into(),
                ));
            }
        }
        if !errors.is_empty() {
            let mut error = V1Error::validation("The request is invalid.");
            for (field, message) in errors {
                error = error.with_field(field, message);
            }
            return Err(error);
        }
        Ok(Self {
            name: name.unwrap_or_default(),
            write,
            trade,
            lifetime_s,
        })
    }
}

/// A newly issued connection credential shown once to its authenticated
/// owner (`ConnectionGrant`), serialized in the Python field order.
#[derive(Clone, Debug)]
pub struct ConnectionGrant {
    /// Opaque revocation identifier.
    pub connection_id: String,
    /// Public MCP endpoint URL to configure in the client.
    pub url: String,
    /// Secret resource-bound bearer credential, returned only at creation.
    token: Secret,
    /// Explicit read/write/trade permissions.
    pub scopes: Vec<String>,
    /// Expiration as UTC epoch seconds.
    pub expires_at: i64,
}

impl ConnectionGrant {
    /// Returns the raw bearer credential; callers render it once and never
    /// store or log it.
    pub fn token(&self) -> &str {
        &self.token.0
    }
}

impl Serialize for ConnectionGrant {
    /// Writes the contract fields in the Python declaration order.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut state = serializer.serialize_struct("ConnectionGrant", 5)?;
        state.serialize_field("connection_id", &self.connection_id)?;
        state.serialize_field("url", &self.url)?;
        state.serialize_field("token", &self.token.0)?;
        state.serialize_field("scopes", &self.scopes)?;
        state.serialize_field("expires_at", &self.expires_at)?;
        state.end()
    }
}

/// The one-time bearer credential, redacted in every `Debug` rendering
/// like Python's `pydantic.Field(repr=False)`.
#[derive(Clone, Eq, PartialEq)]
struct Secret(String);

impl fmt::Debug for Secret {
    /// Writes `***` instead of the credential.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("***")
    }
}

/// One owned connection row of `GET /v1/mcp/connections`, serialized in
/// the stored column order Python's `dict(row)` yields.
#[derive(Clone, Debug, Serialize)]
pub struct ConnectionRow {
    /// Opaque grant identifier.
    pub connection_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Owning user.
    pub user_id: String,
    /// Human-readable connection name.
    pub name: String,
    /// Explicit permissions, split from the stored space-separated text.
    pub scopes: Vec<String>,
    /// Expiration as UTC epoch seconds.
    pub expires_at: i64,
    /// Whether the grant was revoked.
    pub revoked: bool,
}

/// Body of `GET /v1/mcp/connections`: the owned grants and the public
/// MCP endpoint URL, serialized in the Python key order.
#[derive(Clone, Debug, Serialize)]
pub struct ConnectionList {
    /// Owned grants, in storage order, without any credential.
    pub connections: Vec<ConnectionRow>,
    /// Public MCP endpoint URL.
    pub url: String,
}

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

/// The database a connection URL selects, normalized like the engine
/// store's target: in-memory SQLite, a SQLite file or PostgreSQL.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Target {
    /// A private in-memory SQLite database.
    SqliteMemory,
    /// A SQLite database file at an absolute path.
    SqliteFile(PathBuf),
    /// A PostgreSQL server, as a `postgres://` URL.
    Postgres(String),
}

impl Target {
    /// Parses `url` in SQLAlchemy form (`sqlite:///relative`,
    /// `sqlite:////absolute`, `sqlite://`, `postgresql+driver://`) or SQLx
    /// form (`sqlite://relative`, `sqlite::memory:`, `postgres://`),
    /// resolving relative SQLite paths against `cwd`.
    fn parse(url: &str, cwd: &Path) -> Result<Self, McpStoreError> {
        let unsupported = || McpStoreError::Connect("unsupported database URL".into());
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
                return Err(unsupported());
            }
            let path = PathBuf::from(path);
            return Ok(Self::SqliteFile(if path.is_absolute() {
                path
            } else {
                cwd.join(path)
            }));
        }
        let (scheme, rest) = url.split_once("://").ok_or_else(unsupported)?;
        let base = scheme.split('+').next().unwrap_or(scheme);
        match base {
            "postgres" | "postgresql" if !rest.is_empty() => {
                Ok(Self::Postgres(format!("postgres://{rest}")))
            }
            _ => Err(unsupported()),
        }
    }

    /// Returns the URL the SQLx `Any` driver connects with.
    fn sqlx_url(&self) -> String {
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

/// SQLx implementation of [`ConnectionStore`] over one pool of the same
/// database URL the engine's [`joseph_market_store::SqlStore`] uses.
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
        let target = Target::parse(url, &cwd)?;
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
                    .max_connections(8)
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
                    .max_connections(8)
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

/// Failure of [`Authority::new`], answered as a startup error like the
/// Python constructor's `ValueError`.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum AuthorityError {
    /// The configured URL contains whitespace.
    #[error("MCP public URL cannot contain whitespace")]
    WhitespaceUrl,
    /// The configured URL is not a canonical HTTP(S) endpoint.
    #[error("MCP public URL must be a canonical HTTP(S) endpoint")]
    InvalidUrl,
    /// The explicit signing key is shorter than 32 bytes.
    #[error("MCP signing key must contain at least 32 bytes")]
    ShortSigningKey,
    /// The `_FILE` variant of the signing key names an unreadable file;
    /// the message names the variable, never its content.
    #[error("{0}_FILE is not readable")]
    UnreadableKeyFile(String),
    /// The grant storage failed.
    #[error(transparent)]
    Store(#[from] McpStoreError),
}

/// Issues and lists resource-scoped grants without service-token privilege
/// (Python `Authority`), the management half of the MCP credentials; the
/// `/mcp` endpoint verifies the issued tokens elsewhere.
pub struct Authority {
    /// Grant and signing-key storage.
    store: Arc<dyn ConnectionStore>,
    /// Canonical public MCP URL used as both token audience and issuer.
    resource: String,
    /// HMAC-SHA256 signing material of the resource.
    key: String,
}

impl fmt::Debug for Authority {
    /// Writes the resource URL without the signing key.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Authority")
            .field("resource", &self.resource)
            .finish_non_exhaustive()
    }
}

impl Authority {
    /// Builds the authority from the environment: `JOSEPH_MCP_PUBLIC_URL`
    /// (default `http://localhost:8000/mcp`) and `JOSEPH_MCP_SIGNING_KEY`
    /// or the file its `_FILE` variant names, as the Python settings read
    /// them.
    pub async fn from_env(store: Arc<dyn ConnectionStore>) -> Result<Self, AuthorityError> {
        let resource =
            env::var("JOSEPH_MCP_PUBLIC_URL").unwrap_or_else(|_| DEFAULT_RESOURCE.to_owned());
        let signing_key =
            secret_from_lookup("JOSEPH_MCP_SIGNING_KEY", &|name| env::var(name).ok())?;
        Self::new(store, &resource, signing_key.as_deref()).await
    }

    /// Loads the persistent signing material and validates the resource
    /// URL, like the Python constructor: an explicit `signing_key` of at
    /// least 32 bytes wins, else the stored key, else a fresh
    /// `token_urlsafe(48)`-shaped key persisted privately.
    pub async fn new(
        store: Arc<dyn ConnectionStore>,
        resource: &str,
        signing_key: Option<&str>,
    ) -> Result<Self, AuthorityError> {
        let resource = validate_resource(resource)?;
        let key = if let Some(key) = signing_key {
            if key.len() < 32 {
                return Err(AuthorityError::ShortSigningKey);
            }
            key.to_owned()
        } else {
            match store.signing_key().await? {
                Some(stored) if !stored.is_empty() => stored,
                _ => {
                    let generated = base64url(&random_bytes(48));
                    store.store_signing_key(&generated).await?;
                    generated
                }
            }
        };
        Ok(Self {
            store,
            resource,
            key,
        })
    }

    /// Returns the canonical public MCP URL.
    pub fn resource(&self) -> &str {
        &self.resource
    }

    /// Returns the effective signing material. An endpoint that verifies
    /// issued tokens must use the very key this authority signs with —
    /// the environment override, the stored key or the generated one.
    pub fn signing_key(&self) -> &str {
        &self.key
    }

    /// Creates a revocable, audience-bound grant after explicit user setup:
    /// 422 when trading is enabled without writes, 403 when a scoped
    /// reader requests mutation authority. The secret token is returned
    /// once and never stored.
    pub async fn issue(
        &self,
        principal: &Principal,
        request: &ConnectionInput,
    ) -> Result<ConnectionGrant, V1Error> {
        if request.trade && !request.write {
            return Err(V1Error::validation(
                "trading permission requires write permission",
            ));
        }
        if request.write
            && !principal.scopes.is_empty()
            && !principal.scopes.contains("strategy:write")
        {
            return Err(V1Error::forbidden(
                "the current user cannot grant write permission",
            ));
        }
        let connection_id = uuid4_dashed(&uuid4_bytes());
        let mut scopes = vec!["read".to_owned()];
        if request.write {
            scopes.push("write".to_owned());
        }
        if request.trade {
            scopes.push("trade".to_owned());
        }
        let now = now_secs();
        let expires = now + request.lifetime_s;
        let record = ConnectionRecord {
            connection_id: connection_id.clone(),
            tenant_id: principal.tenant_id.clone(),
            user_id: principal.user_id.clone(),
            name: request.name.clone(),
            scopes: scopes.join(" "),
            expires_at: expires,
            revoked: false,
        };
        self.store
            .insert(&record)
            .await
            .map_err(|err| self.store_failure(&err))?;
        let token = self.sign(connection_id.as_str(), principal, &scopes, now, expires);
        Ok(ConnectionGrant {
            connection_id,
            url: self.resource.clone(),
            token: Secret(token),
            scopes,
            expires_at: expires,
        })
    }

    /// Returns the contract body of `GET /v1/mcp/connections`: the owned
    /// grants with their scopes as lists, in storage order, and the public
    /// endpoint URL. No credential is returned.
    pub async fn listing(&self, principal: &Principal) -> Result<ConnectionList, V1Error> {
        let records = self
            .store
            .list(&principal.tenant_id, &principal.user_id)
            .await
            .map_err(|err| self.store_failure(&err))?;
        Ok(ConnectionList {
            connections: records
                .iter()
                .map(|record| ConnectionRow {
                    connection_id: record.connection_id.clone(),
                    tenant_id: record.tenant_id.clone(),
                    user_id: record.user_id.clone(),
                    name: record.name.clone(),
                    scopes: record
                        .scopes
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect(),
                    expires_at: record.expires_at,
                    revoked: record.revoked,
                })
                .collect(),
            url: self.resource.clone(),
        })
    }

    /// Revokes an owned MCP connection for all subsequent requests; 404
    /// when the grant is absent or owned by another tenant or user.
    pub async fn revoke(&self, principal: &Principal, connection_id: &str) -> Result<(), V1Error> {
        let revoked = self
            .store
            .revoke(&principal.tenant_id, &principal.user_id, connection_id)
            .await
            .map_err(|err| self.store_failure(&err))?;
        if revoked {
            Ok(())
        } else {
            Err(V1Error::not_found("MCP connection not found"))
        }
    }

    /// Prints a storage failure with the signing key redacted and returns
    /// the 500 `INTERNAL` response Python's exception handler renders.
    fn store_failure(&self, err: &McpStoreError) -> V1Error {
        eprintln!(
            "mcp connection store failed: {}",
            err.to_string().replace(&self.key, "***")
        );
        V1Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "Something went wrong on our side.",
            true,
        )
    }

    /// Signs the resource-bound HS256 JWT of a new grant in PyJWT's exact
    /// compact form: sorted header, claims in Python's insertion order and
    /// base64url segments without padding.
    fn sign(
        &self,
        connection_id: &str,
        principal: &Principal,
        scopes: &[String],
        now: i64,
        expires: i64,
    ) -> String {
        let scope = scopes
            .iter()
            .map(|scope| py_json_string(scope))
            .collect::<Vec<_>>()
            .join(",");
        let payload = format!(
            "{{\"iss\":{},\"aud\":{},\"sub\":{},\"tenant_id\":{},\"jti\":{},\"scope\":[{}],\"iat\":{},\"exp\":{}}}",
            py_json_string(&self.resource),
            py_json_string(&self.resource),
            py_json_string(&principal.user_id),
            py_json_string(&principal.tenant_id),
            py_json_string(connection_id),
            scope,
            now,
            expires,
        );
        let header = base64url(b"{\"alg\":\"HS256\",\"typ\":\"JWT\"}");
        let claims = base64url(payload.as_bytes());
        let signing_input = format!("{header}.{claims}");
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.key.as_bytes());
        let tag = hmac::sign(&key, signing_input.as_bytes());
        format!("{signing_input}.{}", base64url(tag.as_ref()))
    }
}

/// Returns the UTC epoch seconds, the time base of the Python issuance.
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Reads the secret `name` or the file it names through `lookup`, as the
/// Python `secret_value` does: the direct value wins, both are stripped
/// and an unreadable file names the variable, never its content.
fn secret_from_lookup(
    name: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<String>, AuthorityError> {
    let value = lookup(name).unwrap_or_default();
    let value = value.trim();
    if !value.is_empty() {
        return Ok(Some(value.to_owned()));
    }
    let path = lookup(&format!("{name}_FILE")).unwrap_or_default();
    if path.is_empty() {
        return Ok(None);
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text.trim().to_owned())),
        Err(_) => Err(AuthorityError::UnreadableKeyFile(name.to_owned())),
    }
}

/// Validates and normalizes the public MCP URL like the Python
/// constructor: no whitespace, a canonical `http`/`https` endpoint without
/// userinfo, query or fragment, and no trailing slash.
fn validate_resource(resource: &str) -> Result<String, AuthorityError> {
    let resource = resource.trim();
    if resource.chars().any(char::is_whitespace) {
        return Err(AuthorityError::WhitespaceUrl);
    }
    let (before_fragment, fragment) = match resource.split_once('#') {
        Some((head, tail)) => (head, Some(tail)),
        None => (resource, None),
    };
    let (before_query, query) = match before_fragment.split_once('?') {
        Some((head, tail)) => (head, Some(tail)),
        None => (before_fragment, None),
    };
    let (scheme, rest) = before_query
        .split_once("://")
        .ok_or(AuthorityError::InvalidUrl)?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return Err(AuthorityError::InvalidUrl);
    }
    let authority = match rest.find('/') {
        Some(index) => &rest[..index],
        None => rest,
    };
    if authority.is_empty() {
        return Err(AuthorityError::InvalidUrl);
    }
    if let Some((userinfo, _)) = authority.rsplit_once('@') {
        let (username, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
        if !username.is_empty() || !password.is_empty() {
            return Err(AuthorityError::InvalidUrl);
        }
    }
    if query.is_some_and(|query| !query.is_empty())
        || fragment.is_some_and(|fragment| !fragment.is_empty())
    {
        return Err(AuthorityError::InvalidUrl);
    }
    Ok(resource.trim_end_matches('/').to_owned())
}

/// Encodes `bytes` as base64url (RFC 4648 section 5) without padding, the
/// segment form PyJWT and `secrets.token_urlsafe` produce.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let bits = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        text.push(ALPHABET[(bits >> 18) as usize & 0x3f] as char);
        text.push(ALPHABET[(bits >> 12) as usize & 0x3f] as char);
        if chunk.len() > 1 {
            text.push(ALPHABET[(bits >> 6) as usize & 0x3f] as char);
        }
        if chunk.len() > 2 {
            text.push(ALPHABET[bits as usize & 0x3f] as char);
        }
    }
    text
}

/// Quotes `text` the way Python's `json.dumps` does with the default
/// `ensure_ascii=True`: compact escapes, `\uXXXX` for every non-ASCII
/// character and surrogate pairs above the BMP.
fn py_json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        let code = u32::from(character);
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{0c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            _ if code < 0x20 => {
                let _ = write!(out, "\\u{code:04x}");
            }
            _ if code < 0x7f => out.push(character),
            _ if code < 0x10000 => {
                let _ = write!(out, "\\u{code:04x}");
            }
            _ => {
                let pair = code - 0x10000;
                let _ = write!(
                    out,
                    "\\u{:04x}\\u{:04x}",
                    0xd800 + (pair >> 10),
                    0xdc00 + (pair & 0x3ff)
                );
            }
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Fixture signing material, 48 bytes, generated for the parity
    /// tests.
    const FIXTURE_MATERIAL: &str = "scratch-key-0123456789abcdef0123456789abcdef0123456789";
    /// PyJWT 2.15.1 `jwt.encode` of the fixture claims with
    /// `FIXTURE_MATERIAL` and HS256: iss/aud `http://localhost:8000/mcp`, sub `u1`,
    /// tenant_id `t1`, jti `11111111-2222-4333-8444-555555555555`,
    /// scope read/write/trade, iat 1795277530, exp 1795363930.
    const FIXTURE_TOKEN: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJodHRwOi8vbG9jYWxob3N0OjgwMDAvbWN\
        wIiwiYXVkIjoiaHR0cDovL2xvY2FsaG9zdDo4MDAwL21jcCIsInN1YiI6InUxIiwidGVuYW50X2lkIjo\
        idDEiLCJqdGkiOiIxMTExMTExMS0yMjIyLTQzMzMtODQ0NC01NTU1NTU1NTU1NTUiLCJzY29wZSI6WyJ\
        yZWFkIiwid3JpdGUiLCJ0cmFkZSJdLCJpYXQiOjE3OTUyNzc1MzAsImV4cCI6MTc5NTM2MzkzMH0.Dv_\
        jp4rLnDDq8aZF37Lxvt8jLWLzb0SSDDwTG8DrQ4Q";

    /// Returns a principal of `tenant_id`/`user_id` with `scopes`.
    fn principal(tenant_id: &str, user_id: &str, scopes: &[&str]) -> Principal {
        Principal {
            tenant_id: tenant_id.to_owned(),
            user_id: user_id.to_owned(),
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
        }
    }

    /// Returns the input of `name`, `write` and `trade` with the defaults.
    fn input(name: &str, write: bool, trade: bool) -> ConnectionInput {
        ConnectionInput {
            name: name.to_owned(),
            write,
            trade,
            lifetime_s: DEFAULT_LIFETIME_S,
        }
    }

    /// Parses `json` into a `ConnectionInput`, failing the test on a
    /// decode error.
    fn parse_input(json: &str) -> Result<ConnectionInput, V1Error> {
        ConnectionInput::parse(&serde_json::from_str(json).unwrap())
    }

    /// Returns the contract `field_errors` of the refusal of `json`.
    async fn field_errors_of(json: &str) -> Vec<Value> {
        let error = parse_input(json).unwrap_err();
        assert_eq!(error.code(), "VALIDATION_FAILED");
        let response = axum::response::IntoResponse::into_response(error);
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        body["field_errors"].as_array().unwrap().clone()
    }

    /// Applies the pydantic strict rules in the Python field order.
    #[tokio::test]
    async fn validates_connection_input_like_pydantic() {
        let parsed = parse_input(r#"{"name":"x"}"#).unwrap();
        assert_eq!(
            parsed,
            input("x", false, false),
            "the defaults are read, write false and 86400 seconds"
        );
        assert_eq!(
            parse_input(r#"{"name":"x","lifetime_s":60}"#)
                .unwrap()
                .lifetime_s,
            60
        );
        assert_eq!(
            parse_input(r#"{"name":"x","lifetime_s":2592000}"#)
                .unwrap()
                .lifetime_s,
            MAX_LIFETIME_S
        );
        assert_eq!(
            field_errors_of("{}").await,
            vec![json!({"field": "body.name", "message": "Field required"})]
        );
        assert_eq!(
            field_errors_of(r#"{"name":5}"#).await,
            vec![json!({"field": "body.name", "message": "Input should be a valid string"})]
        );
        assert_eq!(
            field_errors_of(r#"{"name":""}"#).await,
            vec![json!({
                "field": "body.name",
                "message": "String should have at least 1 character"
            })]
        );
        assert_eq!(
            field_errors_of(&format!(r#"{{"name":"{}"}}"#, "x".repeat(MAX_NAME + 1))).await,
            vec![json!({
                "field": "body.name",
                "message": "String should have at most 120 characters"
            })]
        );
        assert_eq!(
            field_errors_of(r#"{"name":"x","write":1}"#).await,
            vec![json!({
                "field": "body.write",
                "message": "Input should be a valid boolean"
            })]
        );
        assert_eq!(
            field_errors_of(r#"{"name":"x","trade":"yes"}"#).await,
            vec![json!({
                "field": "body.trade",
                "message": "Input should be a valid boolean"
            })]
        );
        assert_eq!(
            field_errors_of(r#"{"name":"x","lifetime_s":59}"#).await,
            vec![json!({
                "field": "body.lifetime_s",
                "message": "Input should be greater than or equal to 60"
            })]
        );
        assert_eq!(
            field_errors_of(r#"{"name":"x","lifetime_s":2592001}"#).await,
            vec![json!({
                "field": "body.lifetime_s",
                "message": "Input should be less than or equal to 2592000"
            })]
        );
        for invalid in [
            r#"{"name":"x","lifetime_s":86400.5}"#,
            r#"{"name":"x","lifetime_s":86400.0}"#,
            r#"{"name":"x","lifetime_s":"60"}"#,
            r#"{"name":"x","lifetime_s":true}"#,
        ] {
            assert_eq!(
                field_errors_of(invalid).await,
                vec![json!({
                    "field": "body.lifetime_s",
                    "message": "Input should be a valid integer"
                })],
                "{invalid}"
            );
        }
        assert_eq!(
            field_errors_of(r#"{"name":"x","zzz":1}"#).await,
            vec![json!({
                "field": "body.zzz",
                "message": "Extra inputs are not permitted"
            })]
        );
        assert_eq!(
            field_errors_of(r#"{"write":1,"lifetime_s":1,"zz":2}"#).await,
            vec![
                json!({"field": "body.name", "message": "Field required"}),
                json!({
                    "field": "body.write",
                    "message": "Input should be a valid boolean"
                }),
                json!({
                    "field": "body.lifetime_s",
                    "message": "Input should be greater than or equal to 60"
                }),
                json!({
                    "field": "body.zz",
                    "message": "Extra inputs are not permitted"
                }),
            ],
            "pydantic reports the fields in definition order, then the extras"
        );
    }

    /// Reads the direct value, the file fallback and the refusal like the
    /// Python `secret_value`.
    #[test]
    fn reads_secrets_like_python() {
        let missing =
            std::env::temp_dir().join(format!("joseph-mcp-missing-{}.txt", std::process::id()));
        let map: std::collections::HashMap<String, String> = std::collections::HashMap::from([
            ("NAME".to_owned(), "  direct  ".to_owned()),
            ("BAD_FILE".to_owned(), missing.display().to_string()),
        ]);
        let lookup = |name: &str| map.get(name).cloned();
        // The stripped direct value wins over the file fallback.
        assert_eq!(
            secret_from_lookup("NAME", &lookup).unwrap(),
            Some("direct".to_owned())
        );
        // An unreadable file names the variable, never its content.
        let error = secret_from_lookup("BAD", &lookup).unwrap_err();
        assert_eq!(error, AuthorityError::UnreadableKeyFile("BAD".to_owned()));
        assert_eq!(error.to_string(), "BAD_FILE is not readable");
        // Unset names answer None.
        assert_eq!(secret_from_lookup("MISSING", &lookup).unwrap(), None);
        // A readable file fallback is stripped like the direct value.
        let path =
            std::env::temp_dir().join(format!("joseph-mcp-secret-{}.txt", std::process::id()));
        std::fs::write(&path, "  file-value  \n").unwrap();
        let map: std::collections::HashMap<String, String> =
            std::collections::HashMap::from([("NAME_FILE".to_owned(), path.display().to_string())]);
        let lookup = |name: &str| map.get(name).cloned();
        assert_eq!(
            secret_from_lookup("NAME", &lookup).unwrap(),
            Some("file-value".to_owned())
        );
        let _ = std::fs::remove_file(&path);
    }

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

    /// Checks the URL rules of the Python constructor.
    #[test]
    fn validates_the_resource_url() {
        assert_eq!(
            validate_resource(" http://localhost:8000/mcp ").unwrap(),
            "http://localhost:8000/mcp"
        );
        assert_eq!(
            validate_resource("https://mcp.example.com/mcp/").unwrap(),
            "https://mcp.example.com/mcp"
        );
        for invalid in ["http://local host/mcp", "http://localhost:8000/mc p"] {
            assert_eq!(
                validate_resource(invalid),
                Err(AuthorityError::WhitespaceUrl),
                "{invalid}"
            );
        }
        for invalid in [
            "",
            "localhost:8000/mcp",
            "http:/localhost/mcp",
            "ftp://localhost/mcp",
            "http:///mcp",
            "http://user:pass@localhost/mcp",
            "http://:pass@localhost/mcp",
            "http://localhost/mcp?x=1",
            "http://localhost/mcp#frag",
        ] {
            assert_eq!(
                validate_resource(invalid),
                Err(AuthorityError::InvalidUrl),
                "{invalid}"
            );
        }
        // Python's urlsplit treats an empty userinfo as no credentials, and
        // an empty query or fragment as absent.
        assert_eq!(
            validate_resource("http://@localhost/mcp").unwrap(),
            "http://@localhost/mcp"
        );
        assert_eq!(
            validate_resource("http://localhost/mcp?").unwrap(),
            "http://localhost/mcp?"
        );
    }

    /// Encodes base64url segments without padding.
    #[test]
    fn encodes_base64url() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"\xfb\xff"), "-_8");
        assert_eq!(base64url(b"\xfb"), "-w");
        assert_eq!(
            base64url(b"any outcome here is fine"),
            "YW55IG91dGNvbWUgaGVyZSBpcyBmaW5l"
        );
        let encoded = base64url(&[0xff; 48]);
        assert!(!encoded.contains('='));
        assert_eq!(encoded.len(), 64);
    }

    /// Quotes strings the way Python's `json.dumps` does.
    #[test]
    fn quotes_like_python_json_dumps() {
        assert_eq!(py_json_string("plain"), "\"plain\"");
        assert_eq!(py_json_string("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(
            py_json_string("\t\n\r\u{08}\u{0c}\u{1f}"),
            "\"\\t\\n\\r\\b\\f\\u001f\""
        );
        assert_eq!(py_json_string("ü"), "\"\\u00fc\"");
        assert_eq!(py_json_string("\u{1f600}"), "\"\\ud83d\\ude00\"");
    }

    /// Signs the fixture claims into PyJWT's exact token bytes.
    #[test]
    fn signs_tokens_byte_compatible_with_pyjwt() {
        let authority = Authority {
            store: Arc::new(MemoryConnections::default()),
            resource: "http://localhost:8000/mcp".to_owned(),
            key: FIXTURE_MATERIAL.to_owned(),
        };
        let scopes = vec!["read".to_owned(), "write".to_owned(), "trade".to_owned()];
        let token = authority.sign(
            "11111111-2222-4333-8444-555555555555",
            &principal("t1", "u1", &[]),
            &scopes,
            1_795_277_530,
            1_795_363_930,
        );
        assert_eq!(token, FIXTURE_TOKEN);
    }

    /// Issues, lists and revokes through the in-memory store with the
    /// Python checks and messages.
    #[tokio::test]
    async fn issues_lists_and_revokes_grants() {
        let store = Arc::new(MemoryConnections::default());
        let authority = Authority::new(
            store.clone(),
            "http://localhost:8000/mcp",
            Some(FIXTURE_MATERIAL),
        )
        .await
        .unwrap();
        assert_eq!(authority.resource(), "http://localhost:8000/mcp");
        let owner = principal(
            "t1",
            "u1",
            &["market:read", "strategy:read", "strategy:write"],
        );
        let grant = authority
            .issue(&owner, &input("my bot", true, true))
            .await
            .unwrap();
        assert_eq!(grant.url, "http://localhost:8000/mcp");
        assert_eq!(grant.scopes, ["read", "write", "trade"]);
        assert_eq!(grant.connection_id.len(), 36);
        assert_eq!(grant.token().split('.').count(), 3);
        assert!(
            format!("{grant:?}").contains("***"),
            "the token is redacted in Debug"
        );
        assert!(
            !format!("{grant:?}").contains(grant.token()),
            "no secret leaks"
        );
        let serialized = serde_json::to_string(&grant).unwrap();
        let order = [
            "\"connection_id\"",
            "\"url\"",
            "\"token\"",
            "\"scopes\"",
            "\"expires_at\"",
        ];
        let positions: Vec<usize> = order
            .iter()
            .map(|key| {
                serialized
                    .find(key)
                    .unwrap_or_else(|| panic!("missing {key}"))
            })
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "the grant serializes in the Python field order: {serialized}"
        );
        let scoped = principal("t1", "u2", &["market:read"]);
        let refusal = authority
            .issue(&scoped, &input("reader", true, false))
            .await
            .unwrap_err();
        assert_eq!(refusal.code(), "FORBIDDEN");
        assert_eq!(
            refusal.message(),
            "the current user cannot grant write permission"
        );
        let trading = authority
            .issue(&owner, &input("trader", false, true))
            .await
            .unwrap_err();
        assert_eq!(trading.code(), "VALIDATION_FAILED");
        assert_eq!(
            trading.message(),
            "trading permission requires write permission"
        );
        // An unscoped principal may grant write, as Python's
        // `principal.scopes` emptiness rule allows.
        assert!(
            authority
                .issue(&principal("t1", "u3", &[]), &input("full", true, false))
                .await
                .is_ok()
        );
        let listed = authority.listing(&owner).await.unwrap();
        assert_eq!(listed.url, "http://localhost:8000/mcp");
        assert_eq!(listed.connections.len(), 1);
        assert_eq!(listed.connections[0].name, "my bot");
        assert_eq!(listed.connections[0].scopes, ["read", "write", "trade"]);
        assert!(!listed.connections[0].revoked);
        assert!(listed.connections[0].connection_id == grant.connection_id);
        assert!(
            authority
                .listing(&principal("t2", "u1", &[]))
                .await
                .unwrap()
                .connections
                .is_empty()
        );
        authority
            .revoke(&owner, &grant.connection_id)
            .await
            .unwrap();
        assert!(authority.listing(&owner).await.unwrap().connections[0].revoked);
        // Revoking twice still succeeds: the owned row exists, as the
        // Python UPDATE counts the matched row.
        authority
            .revoke(&owner, &grant.connection_id)
            .await
            .unwrap();
        let unknown = authority
            .revoke(&owner, "00000000-0000-4000-8000-000000000000")
            .await
            .unwrap_err();
        assert_eq!(unknown.code(), "NOT_FOUND");
        assert_eq!(unknown.message(), "MCP connection not found");
        let foreign = authority
            .revoke(&principal("t1", "u2", &[]), &grant.connection_id)
            .await
            .unwrap_err();
        assert_eq!(foreign.code(), "NOT_FOUND");
    }

    /// Persists a generated signing key once and reuses the stored one.
    #[tokio::test]
    async fn persists_and_reuses_the_signing_key() {
        let store = Arc::new(MemoryConnections::default());
        let first = Authority::new(store.clone(), "http://localhost:8000/mcp", None)
            .await
            .unwrap();
        assert!(store.signing_key().await.unwrap().is_some());
        let second = Authority::new(store.clone(), "http://localhost:8000/mcp", None)
            .await
            .unwrap();
        assert_eq!(first.key, second.key, "the stored key is reused");
        assert_eq!(first.key.len(), 64, "token_urlsafe(48) shape");
        let explicit = Authority::new(
            store.clone(),
            "http://localhost:8000/mcp",
            Some("0123456789abcdef0123456789abcdef"),
        )
        .await
        .unwrap();
        assert_eq!(explicit.key, "0123456789abcdef0123456789abcdef");
        let error = Authority::new(store, "http://localhost:8000/mcp", Some("short"))
            .await
            .unwrap_err();
        assert_eq!(error, AuthorityError::ShortSigningKey);
    }
}
