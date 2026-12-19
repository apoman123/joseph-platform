// SPDX-License-Identifier: MIT
//! SQLx connection handling and the value conversions every table shares.

use crate::{PriceAdjustment, StoreError, migrations, url::Target};
use joseph_schema_migrations::{Dialect, Outcome};
use rust_decimal::Decimal;
use serde::{Serialize, de::DeserializeOwned};
use sqlx::{
    AnyPool, AssertSqlSafe, Executor,
    any::{AnyPoolOptions, install_default_drivers},
};
use std::{str::FromStr, sync::Once, time::Duration};

/// How long a SQLite writer waits for another writer, as in the Python service.
const SQLITE_BUSY_TIMEOUT_MS: u32 = 10_000;
/// Connections kept for a file or server database.
const MAX_CONNECTIONS: u32 = 8;
/// Runtime recorded in the migration ledger.
const APPLIED_BY: &str = concat!(
    "rust ",
    env!("CARGO_PKG_NAME"),
    " ",
    env!("CARGO_PKG_VERSION")
);

/// Database engine behind a [`SqlStore`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    /// SQLite, in memory or in a file.
    Sqlite,
    /// A PostgreSQL server.
    Postgres,
}

/// SQLx-backed implementation of every market store port.
#[derive(Clone)]
pub struct SqlStore {
    /// Shared connection pool for either backend.
    pub(crate) pool: AnyPool,
    /// Engine the pool connects to.
    backend: Backend,
}

impl std::fmt::Debug for SqlStore {
    /// Writes the backend to `formatter` without the connection URL.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SqlStore")
            .field("backend", &self.backend)
            .finish_non_exhaustive()
    }
}

impl SqlStore {
    /// Connects to the database named by `url`, in SQLx or SQLAlchemy form.
    ///
    /// A file SQLite database and its parent directory are created when
    /// missing and use WAL with a 10 s busy timeout, like the Python
    /// service. An in-memory database lives on one shared connection.
    /// Tables are not created; call [`SqlStore::migrate`].
    pub async fn connect(url: &str) -> Result<Self, StoreError> {
        static DRIVERS: Once = Once::new();
        DRIVERS.call_once(install_default_drivers);
        let cwd = std::env::current_dir()
            .map_err(|err| StoreError::Invalid(format!("working directory unavailable: {err}")))?;
        let target = Target::parse(url, &cwd)?;
        let options = AnyPoolOptions::new();
        let (backend, options) = match &target {
            Target::SqliteMemory => (
                Backend::Sqlite,
                options
                    .max_connections(1)
                    .min_connections(1)
                    .idle_timeout(None)
                    .max_lifetime(None),
            ),
            Target::SqliteFile(path) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| {
                        StoreError::Invalid(format!("cannot create database directory: {err}"))
                    })?;
                }
                // SQLite treats an empty file as a new database.
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|err| {
                        StoreError::Invalid(format!("cannot create database file: {err}"))
                    })?;
                (
                    Backend::Sqlite,
                    options
                        .max_connections(MAX_CONNECTIONS)
                        .after_connect(|conn, _meta| {
                            Box::pin(async move {
                                conn.execute("PRAGMA journal_mode=WAL").await?;
                                conn.execute("PRAGMA synchronous=NORMAL").await?;
                                conn.execute(AssertSqlSafe(format!(
                                    "PRAGMA busy_timeout={SQLITE_BUSY_TIMEOUT_MS}"
                                )))
                                .await?;
                                Ok(())
                            })
                        }),
                )
            }
            Target::Postgres(_) => (
                Backend::Postgres,
                options
                    .max_connections(MAX_CONNECTIONS)
                    .acquire_timeout(Duration::from_secs(10)),
            ),
        };
        let pool = options.connect(&target.sqlx_url()).await?;
        Ok(Self { pool, backend })
    }

    /// Brings the database to the newest Market schema version with the
    /// migrations shared with the Python service (see [`crate::MIGRATIONS`]).
    ///
    /// A database without a version ledger whose tables match the baseline
    /// (created by either service before versioning) is adopted, never
    /// recreated. Pending migrations run one transaction each under the
    /// migration lock, so services starting together migrate once.
    ///
    /// # Errors
    ///
    /// [`StoreError::Schema`] when the database is newer than this release,
    /// an applied migration changed or the database is not a Market
    /// database; the service must not start then.
    pub async fn migrate(&self) -> Result<Outcome, StoreError> {
        let dialect = match self.backend {
            Backend::Sqlite => Dialect::Sqlite,
            Backend::Postgres => Dialect::Postgres,
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
            });
        let mut conn = self.pool.acquire().await?;
        Ok(joseph_schema_migrations::migrate(
            &mut conn,
            dialect,
            &migrations::CATALOG,
            APPLIED_BY,
            now_ms,
        )
        .await?)
    }

    /// Returns the database engine of this store.
    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// Closes every pooled connection.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}

/// Converts the epoch milliseconds or count `value` of `field` to a column integer.
pub(crate) fn to_db(value: u64, field: &str) -> Result<i64, StoreError> {
    i64::try_from(value)
        .map_err(|_| StoreError::Invalid(format!("{field} exceeds the 64-bit range")))
}

/// Converts the stored integer `value` of `field` back to an unsigned value.
pub(crate) fn from_db(value: i64, field: &str) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError::Corrupt(format!("negative {field}")))
}

/// Converts the optional stored integer `value` of `field` to an unsigned value.
pub(crate) fn from_db_opt(value: Option<i64>, field: &str) -> Result<Option<u64>, StoreError> {
    value.map(|value| from_db(value, field)).transpose()
}

/// Parses the stored exact decimal `text` of `field`.
pub(crate) fn decimal(text: &str, field: &str) -> Result<Decimal, StoreError> {
    Decimal::from_str(text)
        .or_else(|_| Decimal::from_scientific(text))
        .map_err(|_| StoreError::Corrupt(format!("{field} is not a decimal: {text:?}")))
}

/// Parses the optional stored decimal `text` of `field`.
pub(crate) fn decimal_opt(
    text: Option<String>,
    field: &str,
) -> Result<Option<Decimal>, StoreError> {
    text.map(|text| decimal(&text, field)).transpose()
}

/// Returns the contract token of the serde enum `value`.
pub(crate) fn token<T: Serialize>(value: &T) -> Result<String, StoreError> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => Ok(text),
        _ => Err(StoreError::Invalid("value has no contract token".into())),
    }
}

/// Parses the contract token `text` of `field` into a serde enum.
pub(crate) fn parse_token<T: DeserializeOwned>(text: &str, field: &str) -> Result<T, StoreError> {
    serde_json::from_value(serde_json::Value::String(text.to_owned()))
        .map_err(|_| StoreError::Corrupt(format!("unknown {field} {text:?}")))
}

/// Returns the contract token of the price adjustment `adjustment`.
pub(crate) fn adjustment_text(adjustment: PriceAdjustment) -> &'static str {
    match adjustment {
        PriceAdjustment::Raw => "RAW",
        PriceAdjustment::Split => "SPLIT",
        PriceAdjustment::All => "ALL",
    }
}

/// Serializes `value` as JSON text with sorted keys, as the Python service stores it.
pub(crate) fn json_text(value: &serde_json::Value) -> Result<String, StoreError> {
    // serde_json maps are ordered by key without the `preserve_order` feature.
    serde_json::to_string(value)
        .map_err(|err| StoreError::Invalid(format!("unserializable JSON: {err}")))
}

/// Parses the stored JSON `text` of `field`.
pub(crate) fn parse_json(text: &str, field: &str) -> Result<serde_json::Value, StoreError> {
    serde_json::from_str(text).map_err(|_| StoreError::Corrupt(format!("{field} is not JSON")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Timeframe;

    /// Checks contract token round trips and range checks.
    #[test]
    fn converts_tokens_and_integers() {
        assert_eq!(token(&Timeframe::Month).unwrap(), "1M");
        assert_eq!(
            parse_token::<Timeframe>("5m", "timeframe").unwrap(),
            Timeframe::FiveMinutes
        );
        assert!(parse_token::<Timeframe>("7m", "timeframe").is_err());
        assert!(to_db(u64::MAX, "start_ms").is_err());
        assert!(from_db(-1, "start_ms").is_err());
        assert_eq!(decimal("1E+2", "open").unwrap(), Decimal::from(100));
    }

    /// Checks that an in-memory store keeps its tables across statements
    /// and that migrating twice applies every migration once.
    #[tokio::test]
    async fn migrates_an_in_memory_database_twice() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        let latest = crate::MIGRATIONS.latest();
        let first = store.migrate().await.unwrap();
        assert_eq!((first.from, first.to, first.stamped), (0, latest, false));
        let second = store.migrate().await.unwrap();
        assert_eq!((second.from, second.to), (latest, latest));
        assert_eq!(store.backend(), Backend::Sqlite);
        let tables: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
                .fetch_all(&store.pool)
                .await
                .unwrap();
        let names: Vec<_> = tables.into_iter().map(|(name,)| name).collect();
        assert_eq!(
            names,
            [
                "alert_outbox",
                "alert_subscriptions",
                "backtest_multi_runs",
                "backtest_runs",
                "candle_cache",
                "candle_cache_coverage",
                "inbox",
                "instrument_catalog",
                "joseph_schema_migrations",
                "mcp_connections",
                "mcp_resource_keys",
                "outbox",
                "python_script_heads",
                "python_script_jobs",
                "python_script_versions",
                "screener_setups",
                "signals",
                "sparse_bar_coverage",
                "sparse_bars",
                "strategy_activations",
                "terminal_workspace_sets",
                "trade_coverage",
                "trade_minutes",
                "trade_seconds",
                "user_instrument_groups",
                "watchlists"
            ]
        );
    }
}
