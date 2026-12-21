// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Persistence of the tenant's multi-instrument backtest runs: the
//! `backtest_multi_runs` table (Market migration 8) that the Python
//! Market service's `joseph/scripts/multi_runs.py` also reads and writes.
//!
//! One row keeps one multi-run: the pinned script, the window, the
//! settings, inputs and selection (explicit ids, groups with their top-N
//! cap, watchlists) as JSON, plus the status, the resolution record, one
//! outcome entry per instrument, the aggregate report, the annualisation
//! convention, the run's warnings and its timestamps. Rows change only
//! through this module; the status guards (`pending`/`running` only)
//! keep a deleted or already-terminal run untouched by a late batch.

use futures_util::future::BoxFuture;
use joseph_market_store::StoreError;
use sqlx::{
    AnyPool, Executor, Row,
    any::{AnyPoolOptions, install_default_drivers},
};
use std::{
    env, fmt,
    path::{Path, PathBuf},
    sync::Once,
    time::Duration,
};

/// Longest wait a SQLite writer takes for another writer, as in the
/// Python service.
const SQLITE_BUSY_TIMEOUT_MS: u32 = 10_000;
/// Connections kept for a file or server database.
const MAX_CONNECTIONS: u32 = 8;
/// The error a restart stamps onto runs that were still in flight
/// (Python `multi_runs._ABANDONED`).
pub const ABANDONED: &str = "server restarted before this multi-run completed; submit a new run";

/// Slashes between the `sqlite:` scheme and a file path in the SQLx URL:
/// the `Any` driver parses the URL with `url::Url`, which rejects the
/// backslashes of a Windows path inside an authority; the opaque
/// `sqlite:C:\...` form parses and the SQLite driver accepts it exactly
/// like `sqlite://C:\...` (the engine store's convention).
#[cfg(windows)]
const SQLX_URL_SLASHES: &str = "";
/// Two slashes on every platform whose paths carry no backslashes.
#[cfg(not(windows))]
const SQLX_URL_SLASHES: &str = "//";

/// One stored multi-instrument backtest run.
#[derive(Clone, Debug, PartialEq)]
pub struct MultiRunRow {
    /// Owning tenant.
    pub tenant_id: String,
    /// Run id (`mrun_` and 16 hexadecimal digits).
    pub run_id: String,
    /// Id of the script every instrument ran.
    pub script_id: String,
    /// Pinned script version, 0 for catalog scripts.
    pub version: i32,
    /// Language the script runs in.
    pub language: String,
    /// Chart timeframe of the runs.
    pub timeframe: String,
    /// Requested window start in UTC epoch milliseconds, if bounded.
    pub from_ms: Option<i64>,
    /// Requested window end in UTC epoch milliseconds, if bounded.
    pub to_ms: Option<i64>,
    /// Per-instrument run settings as JSON text.
    pub settings_json: String,
    /// Script input values as JSON text.
    pub inputs_json: String,
    /// The selection as asked as JSON text.
    pub selection_json: String,
    /// pending, running, complete, failed or cancelled.
    pub status: String,
    /// How the selection expanded as JSON text, if resolved.
    pub resolution_json: Option<String>,
    /// One entry per instrument as JSON text, if the batch finished.
    pub outcomes_json: Option<String>,
    /// The aggregate report bundle as JSON text, if one completed.
    pub aggregate_json: Option<String>,
    /// The aggregate's annualisation convention.
    pub periods_per_year: Option<f64>,
    /// Pooling and convention warnings as JSON text.
    pub warnings_json: String,
    /// Job-level failure reason.
    pub error: Option<String>,
    /// Launch time in UTC epoch milliseconds.
    pub created_at_ms: i64,
    /// Time of the last status change in UTC epoch milliseconds.
    pub updated_at_ms: i64,
}

/// The stored sections of a finished multi-run.
#[derive(Clone, Debug)]
pub struct Completion {
    /// How the selection expanded, as JSON text.
    pub resolution_json: String,
    /// One entry per selected instrument, in run order, as JSON text.
    pub outcomes_json: String,
    /// The aggregate bundle, as JSON text, or None when no instrument
    /// completed.
    pub aggregate_json: Option<String>,
    /// The aggregate's annualisation convention.
    pub periods_per_year: Option<f64>,
    /// The run's warnings, as JSON text.
    pub warnings_json: String,
}

/// Port of the persisted multi-instrument backtest runs.
pub trait MultiRunStore: Send + Sync {
    /// Inserts `row`; returns whether it was inserted (ids are freshly
    /// generated, so a conflict means a caller bug).
    fn insert<'a>(&'a self, row: &'a MultiRunRow) -> BoxFuture<'a, Result<bool, StoreError>>;

    /// Marks pending run `run_id` of `tenant_id` running.
    fn start<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// Stores a finished run's outcomes and aggregate; a run that
    /// already reached a terminal state changes nothing.
    fn complete<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
        completion: &'a Completion,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// Marks run `run_id` of `tenant_id` failed with its job-level
    /// error; a run that already reached a terminal state changes
    /// nothing.
    fn fail<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
        error: &'a str,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// Marks a pending or running run cancelled; a run that already
    /// reached a terminal state changes nothing.
    fn cancel<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    /// Lists the runs of `tenant_id`, newest first (ties by id).
    fn list<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<MultiRunRow>, StoreError>>;

    /// Returns run `run_id` of `tenant_id`.
    fn get<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<MultiRunRow>, StoreError>>;

    /// Deletes run `run_id` of `tenant_id`; returns whether it existed.
    fn delete<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;

    /// Marks every pending or running run of every tenant failed with
    /// [`ABANDONED`], the restart semantics of the Python store's
    /// constructor.
    fn abandon_in_flight<'a>(&'a self, now_ms: i64) -> BoxFuture<'a, Result<(), StoreError>>;
}

/// SQLx implementation of [`MultiRunStore`] over one pool of the same
/// database URL the engine's [`joseph_market_store::SqlStore`] uses.
///
/// The table comes from the shared migration 8; this store never
/// migrates, so the engine migrates before the pool connects. A SQLite
/// URL must name a file or a server database: an in-memory SQLite
/// database belongs to one pool only, so a second pool would not see
/// the migrated tables.
#[derive(Clone)]
pub struct SqlMultiRuns {
    /// Pool of the shared database.
    pool: AnyPool,
}

impl fmt::Debug for SqlMultiRuns {
    /// Writes the store name without the connection URL, which may
    /// carry credentials.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SqlMultiRuns")
    }
}

impl SqlMultiRuns {
    /// Connects to the database named by `url` in SQLx or SQLAlchemy
    /// form and stamps every still-in-flight run failed with
    /// [`ABANDONED`] at `now_ms`, the Python store's restart
    /// semantics.
    ///
    /// # Errors
    ///
    /// Returns a store error when the URL is unsupported, the file
    /// database cannot be created or the pool cannot connect, or the
    /// restart stamp fails.
    pub async fn connect(url: &str, now_ms: i64) -> Result<Self, StoreError> {
        static DRIVERS: Once = Once::new();
        DRIVERS.call_once(install_default_drivers);
        let cwd = env::current_dir()
            .map_err(|err| StoreError::Invalid(format!("working directory unavailable: {err}")))?;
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
        .map_err(StoreError::from)?;
        let store = Self { pool };
        store.abandon_in_flight(now_ms).await?;
        Ok(store)
    }
}

/// Reads one stored multi-run row.
fn row_at(row: &sqlx::any::AnyRow) -> Result<MultiRunRow, StoreError> {
    Ok(MultiRunRow {
        tenant_id: row.try_get(0)?,
        run_id: row.try_get(1)?,
        script_id: row.try_get(2)?,
        version: row.try_get(3)?,
        language: row.try_get(4)?,
        timeframe: row.try_get(5)?,
        from_ms: row.try_get(6)?,
        to_ms: row.try_get(7)?,
        settings_json: row.try_get(8)?,
        inputs_json: row.try_get(9)?,
        selection_json: row.try_get(10)?,
        status: row.try_get(11)?,
        resolution_json: row.try_get(12)?,
        outcomes_json: row.try_get(13)?,
        aggregate_json: row.try_get(14)?,
        periods_per_year: row.try_get(15)?,
        warnings_json: row.try_get(16)?,
        error: row.try_get(17)?,
        created_at_ms: row.try_get(18)?,
        updated_at_ms: row.try_get(19)?,
    })
}

/// Lists a tenant's runs, newest first.
const RUNS_SQL: &str = "SELECT tenant_id, run_id, script_id, version, language, timeframe, \
                        from_ms, to_ms, settings_json, inputs_json, selection_json, status, \
                        resolution_json, outcomes_json, aggregate_json, periods_per_year, \
                        warnings_json, error, created_at_ms, updated_at_ms \
                        FROM backtest_multi_runs WHERE tenant_id = $1 \
                        ORDER BY created_at_ms DESC, run_id DESC";

/// Reads one run by id.
const RUN_SQL: &str = "SELECT tenant_id, run_id, script_id, version, language, timeframe, \
                       from_ms, to_ms, settings_json, inputs_json, selection_json, status, \
                       resolution_json, outcomes_json, aggregate_json, periods_per_year, \
                       warnings_json, error, created_at_ms, updated_at_ms \
                       FROM backtest_multi_runs WHERE tenant_id = $1 AND run_id = $2";

impl SqlMultiRuns {
    /// See [`MultiRunStore::insert`].
    async fn add(&self, row: &MultiRunRow) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "INSERT INTO backtest_multi_runs (tenant_id, run_id, script_id, version, language, \
             timeframe, from_ms, to_ms, settings_json, inputs_json, selection_json, status, \
             resolution_json, outcomes_json, aggregate_json, periods_per_year, warnings_json, \
             error, created_at_ms, updated_at_ms) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, \
             $17, $18, $19, $20)",
        )
        .bind(row.tenant_id.as_str())
        .bind(row.run_id.as_str())
        .bind(row.script_id.as_str())
        .bind(row.version)
        .bind(row.language.as_str())
        .bind(row.timeframe.as_str())
        .bind(row.from_ms)
        .bind(row.to_ms)
        .bind(row.settings_json.as_str())
        .bind(row.inputs_json.as_str())
        .bind(row.selection_json.as_str())
        .bind(row.status.as_str())
        .bind(row.resolution_json.as_deref())
        .bind(row.outcomes_json.as_deref())
        .bind(row.aggregate_json.as_deref())
        .bind(row.periods_per_year)
        .bind(row.warnings_json.as_str())
        .bind(row.error.as_deref())
        .bind(row.created_at_ms)
        .bind(row.updated_at_ms)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// See [`MultiRunStore::start`].
    async fn begin(&self, tenant_id: &str, run_id: &str, now_ms: i64) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE backtest_multi_runs SET status = 'running', updated_at_ms = $3 \
             WHERE tenant_id = $1 AND run_id = $2 AND status = 'pending'",
        )
        .bind(tenant_id)
        .bind(run_id)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// See [`MultiRunStore::complete`].
    async fn finish(
        &self,
        tenant_id: &str,
        run_id: &str,
        completion: &Completion,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE backtest_multi_runs SET status = 'complete', resolution_json = $3, \
             outcomes_json = $4, aggregate_json = $5, periods_per_year = $6, warnings_json = $7, \
             error = NULL, updated_at_ms = $8 \
             WHERE tenant_id = $1 AND run_id = $2 AND status IN ('pending', 'running')",
        )
        .bind(tenant_id)
        .bind(run_id)
        .bind(completion.resolution_json.as_str())
        .bind(completion.outcomes_json.as_str())
        .bind(completion.aggregate_json.as_deref())
        .bind(completion.periods_per_year)
        .bind(completion.warnings_json.as_str())
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// See [`MultiRunStore::fail`].
    async fn mark_failed(
        &self,
        tenant_id: &str,
        run_id: &str,
        error: &str,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE backtest_multi_runs SET status = 'failed', error = $3, updated_at_ms = $4 \
             WHERE tenant_id = $1 AND run_id = $2 AND status IN ('pending', 'running')",
        )
        .bind(tenant_id)
        .bind(run_id)
        .bind(error)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// See [`MultiRunStore::cancel`].
    async fn mark_cancelled(
        &self,
        tenant_id: &str,
        run_id: &str,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE backtest_multi_runs SET status = 'cancelled', updated_at_ms = $3 \
             WHERE tenant_id = $1 AND run_id = $2 AND status IN ('pending', 'running')",
        )
        .bind(tenant_id)
        .bind(run_id)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// See [`MultiRunStore::list`].
    async fn select_all(&self, tenant_id: &str) -> Result<Vec<MultiRunRow>, StoreError> {
        let rows = sqlx::query(RUNS_SQL)
            .bind(tenant_id)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(row_at).collect()
    }

    /// See [`MultiRunStore::get`].
    async fn select_one(
        &self,
        tenant_id: &str,
        run_id: &str,
    ) -> Result<Option<MultiRunRow>, StoreError> {
        let row = sqlx::query(RUN_SQL)
            .bind(tenant_id)
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(row_at).transpose()
    }

    /// See [`MultiRunStore::delete`].
    async fn remove(&self, tenant_id: &str, run_id: &str) -> Result<bool, StoreError> {
        let result =
            sqlx::query("DELETE FROM backtest_multi_runs WHERE tenant_id = $1 AND run_id = $2")
                .bind(tenant_id)
                .bind(run_id)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() == 1)
    }

    /// See [`MultiRunStore::abandon_in_flight`].
    async fn abandon(&self, now_ms: i64) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE backtest_multi_runs SET status = 'failed', error = $1, updated_at_ms = $2 \
             WHERE status IN ('pending', 'running')",
        )
        .bind(ABANDONED)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

impl MultiRunStore for SqlMultiRuns {
    fn insert<'a>(&'a self, row: &'a MultiRunRow) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(self.add(row))
    }

    fn start<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.begin(tenant_id, run_id, now_ms))
    }

    fn complete<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
        completion: &'a Completion,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.finish(tenant_id, run_id, completion, now_ms))
    }

    fn fail<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
        error: &'a str,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.mark_failed(tenant_id, run_id, error, now_ms))
    }

    fn cancel<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.mark_cancelled(tenant_id, run_id, now_ms))
    }

    fn list<'a>(
        &'a self,
        tenant_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<MultiRunRow>, StoreError>> {
        Box::pin(self.select_all(tenant_id))
    }

    fn get<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<MultiRunRow>, StoreError>> {
        Box::pin(self.select_one(tenant_id, run_id))
    }

    fn delete<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        Box::pin(self.remove(tenant_id, run_id))
    }

    fn abandon_in_flight<'a>(&'a self, now_ms: i64) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.abandon(now_ms))
    }
}

/// The database a pool connects to, parsed the way the MCP connection
/// store parses it: SQLAlchemy or SQLx form, relative SQLite paths
/// resolved against the working directory.
enum Target {
    /// A private in-memory SQLite database.
    SqliteMemory,
    /// A SQLite database file at an absolute path.
    SqliteFile(PathBuf),
    /// A PostgreSQL server, as a `postgres://` URL.
    Postgres(String),
}

impl Target {
    /// Parses `url`, resolving relative SQLite paths against `cwd`.
    ///
    /// # Errors
    ///
    /// Returns an invalid-store error for an unsupported scheme.
    fn parse(url: &str, cwd: &Path) -> Result<Self, StoreError> {
        let unsupported = || StoreError::Invalid("unsupported database URL".into());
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
