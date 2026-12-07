// SPDX-License-Identifier: MIT
//! SQLx storage implementing the repository ports of `joseph-execution-core`
//! on the schema of the Python Execution service.
//!
//! [`SqlStore`] owns one SQLx `Any` pool (SQLite or PostgreSQL) and a small
//! dedicated Tokio runtime that drives it. The core's ports are blocking,
//! so every statement is sent to that runtime and the calling thread waits
//! for the answer; callers on an async runtime use `spawn_blocking`.
//!
//! Semantics follow `adapters/persistence/sql.py`:
//!
//! * one process-wide lock serializes units of work (SQLite allows one
//!   writer; the Python service uses the same lock on every engine);
//! * a unit of work is one database transaction that commits when the work
//!   returns `Ok` and rolls back otherwise;
//! * uniqueness that protects against duplicate orders is enforced by the
//!   database (`uq_intent_idempotency`, `uq_order_client_id`,
//!   `uq_fill_exchange_id`, `uq_outbox_key`, ...), and `orders.version` is
//!   compared and set in SQL;
//! * decimals are exact text written with the core's `decimals::fmt`, times
//!   are epoch milliseconds and JSON columns hold contract payloads.
//!
//! A storage failure inside a unit of work is recorded, the remaining
//! statements of that unit are skipped, and the whole unit rolls back and
//! returns the failure, so a failed read can never lead to a committed
//! write.

mod migrations;
mod pyjson;
mod repos;
mod schema;
mod url;
mod writer_lock;

pub use joseph_schema_migrations::{MigrationError, Outcome as MigrationOutcome};
pub use migrations::CATALOG as MIGRATIONS;
pub use pyjson::dumps as python_json;
pub use repos::SqlUnitOfWork;
pub use schema::TABLES;
pub use writer_lock::{
    ADVISORY_CLASS, LOCK_FILE_SUFFIX, MONITOR_INTERVAL, WriterLock, WriterLockError, lock_file_path,
};

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError, RwLock};
use std::time::Duration;

use joseph_execution_core::domain::audit::AuditEvent;
use joseph_execution_core::domain::deployments::Deployment;
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{Clock, PortResult, Store, UnitOfWork};
use sqlx::any::{AnyPoolOptions, install_default_drivers};
use sqlx::{Any, AnyConnection, AnyPool, AssertSqlSafe, Executor, Row, Transaction};

use url::Target;
use writer_lock::Fence;

/// How long a SQLite writer waits for another writer, as in the Python service.
const SQLITE_BUSY_TIMEOUT_MS: u32 = 10_000;
/// How long a caller waits for a SQLite file connection.
const SQLITE_ACQUIRE_TIMEOUT_S: u64 = 120;
/// Connections kept for a file or server database.
const MAX_CONNECTIONS: u32 = 8;
/// Worker threads of the storage runtime.
const STORAGE_THREADS: usize = 2;
/// Runtime recorded in the migration ledger.
const APPLIED_BY: &str = concat!(
    "rust ",
    env!("CARGO_PKG_NAME"),
    " ",
    env!("CARGO_PKG_VERSION")
);

/// Failure of the storage layer; messages never contain the database URL.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// The database rejected a statement or the connection failed.
    #[error("execution store database error: {0}")]
    Database(String),
    /// The database cannot be brought to this release's schema: it is
    /// newer, an applied migration changed, or it is another database.
    #[error(transparent)]
    Schema(#[from] MigrationError),
    /// The database URL uses an unsupported scheme or form.
    #[error("unsupported execution store URL; use sqlite or postgresql")]
    UnsupportedUrl,
    /// The caller supplied a value the store cannot persist.
    #[error("invalid execution store input: {0}")]
    Invalid(String),
    /// A stored row could not be decoded into its domain type.
    #[error("corrupt execution store row: {0}")]
    Corrupt(String),
    /// The storage runtime stopped while a statement was pending.
    #[error("execution store runtime stopped")]
    Stopped,
}

impl From<sqlx::Error> for StorageError {
    /// Wraps `err` without its connection details, which may hold secrets.
    fn from(err: sqlx::Error) -> Self {
        let class = match &err {
            sqlx::Error::Database(db) => {
                return Self::Database(format!(
                    "{} (code {})",
                    db.message(),
                    db.code().as_deref().unwrap_or("unknown")
                ));
            }
            sqlx::Error::Configuration(_) => "configuration",
            sqlx::Error::Io(_) => "I/O",
            sqlx::Error::Tls(_) => "TLS",
            sqlx::Error::Protocol(_) => "protocol",
            sqlx::Error::RowNotFound => "row not found",
            sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_) => "decode",
            sqlx::Error::PoolTimedOut => "pool timed out",
            sqlx::Error::PoolClosed => "pool closed",
            _ => "driver",
        };
        Self::Database(class.to_owned())
    }
}

impl From<StorageError> for ExecutionError {
    /// Maps a storage failure to a retryable `INTERNAL` execution error.
    fn from(err: StorageError) -> Self {
        ExecutionError::new(ErrorCode::Internal, err.to_string()).retryable(true)
    }
}

/// Database engine behind a [`SqlStore`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    /// SQLite, in memory or in a file.
    Sqlite,
    /// A PostgreSQL server.
    Postgres,
}

/// One bound statement parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Arg {
    /// Text or NULL.
    Text(Option<String>),
    /// Integer or NULL.
    Int(Option<i64>),
    /// Boolean.
    Bool(bool),
}

/// A SQL statement with its parameters (`$1`, `$2`, ... in order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stmt {
    /// SQL text.
    pub(crate) sql: String,
    /// Parameters in placeholder order.
    pub(crate) args: Vec<Arg>,
}

impl Stmt {
    /// Starts a statement of `sql` without parameters.
    pub(crate) fn new(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            args: Vec::new(),
        }
    }

    /// Binds the text `value`.
    pub(crate) fn text(mut self, value: impl Into<String>) -> Self {
        self.args.push(Arg::Text(Some(value.into())));
        self
    }

    /// Binds the optional text `value`.
    pub(crate) fn opt_text(mut self, value: Option<impl Into<String>>) -> Self {
        self.args.push(Arg::Text(value.map(Into::into)));
        self
    }

    /// Binds the integer `value`.
    pub(crate) fn int(mut self, value: i64) -> Self {
        self.args.push(Arg::Int(Some(value)));
        self
    }

    /// Binds the optional integer `value`.
    pub(crate) fn opt_int(mut self, value: Option<i64>) -> Self {
        self.args.push(Arg::Int(value));
        self
    }

    /// Binds the boolean `value`.
    pub(crate) fn flag(mut self, value: bool) -> Self {
        self.args.push(Arg::Bool(value));
        self
    }
}

/// One decoded column value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cell {
    /// SQL NULL.
    Null,
    /// An integer (booleans are selected as 0/1 integers).
    Int(i64),
    /// Text.
    Text(String),
}

/// Runs `stmt` on `conn`; returns the rows affected.
async fn execute_on(conn: &mut AnyConnection, stmt: &Stmt) -> Result<u64, sqlx::Error> {
    let mut query = sqlx::query(AssertSqlSafe(stmt.sql.as_str()));
    for arg in &stmt.args {
        query = match arg {
            Arg::Text(value) => query.bind(value.clone()),
            Arg::Int(value) => query.bind(*value),
            Arg::Bool(value) => query.bind(*value),
        };
    }
    Ok(query.execute(conn).await?.rows_affected())
}

/// Runs `stmt` on `conn` and decodes every row into cells.
async fn fetch_on(conn: &mut AnyConnection, stmt: &Stmt) -> Result<Vec<Vec<Cell>>, sqlx::Error> {
    let mut query = sqlx::query(AssertSqlSafe(stmt.sql.as_str()));
    for arg in &stmt.args {
        query = match arg {
            Arg::Text(value) => query.bind(value.clone()),
            Arg::Int(value) => query.bind(*value),
            Arg::Bool(value) => query.bind(*value),
        };
    }
    let rows = query.fetch_all(conn).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut cells = Vec::with_capacity(row.len());
        for index in 0..row.len() {
            let cell = if let Ok(value) = row.try_get::<Option<String>, _>(index) {
                value.map_or(Cell::Null, Cell::Text)
            } else {
                let value: Option<i64> = row.try_get(index)?;
                value.map_or(Cell::Null, Cell::Int)
            };
            cells.push(cell);
        }
        out.push(cells);
    }
    Ok(out)
}

/// Checks whether `err` is a unique-constraint violation.
fn is_unique_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if db.kind() == sqlx::error::ErrorKind::UniqueViolation)
}

/// Runs `stmt` inside a savepoint on `conn`; a unique violation rolls the
/// savepoint back (the transaction stays usable on PostgreSQL) and returns
/// `Ok(false)`.
async fn execute_unique_on(conn: &mut AnyConnection, stmt: &Stmt) -> Result<bool, sqlx::Error> {
    conn.execute("SAVEPOINT joseph_unique").await?;
    match execute_on(conn, stmt).await {
        Ok(_) => {
            conn.execute("RELEASE SAVEPOINT joseph_unique").await?;
            Ok(true)
        }
        Err(err) if is_unique_violation(&err) => {
            conn.execute("ROLLBACK TO SAVEPOINT joseph_unique").await?;
            conn.execute("RELEASE SAVEPOINT joseph_unique").await?;
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

/// The storage runtime; shut down in the background when dropped, so the
/// store may be dropped from inside another runtime.
struct DbRuntime(Option<tokio::runtime::Runtime>);

impl DbRuntime {
    /// Returns a handle of the runtime.
    fn handle(&self) -> Option<&tokio::runtime::Handle> {
        self.0.as_ref().map(tokio::runtime::Runtime::handle)
    }
}

impl Drop for DbRuntime {
    /// Stops the runtime without waiting for its tasks.
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

/// Shared state of a [`SqlStore`].
struct Inner {
    /// Connection pool for either backend.
    pool: AnyPool,
    /// Engine the pool connects to.
    backend: Backend,
    /// Source of `created_at_ms`/`updated_at_ms` the ports do not pass.
    clock: Arc<dyn Clock>,
    /// Serializes units of work (Python's process-wide lock).
    writer: Mutex<()>,
    /// Database the store connects to.
    target: Target,
    /// PostgreSQL writer lock every commit checks, once taken.
    fence: RwLock<Option<Fence>>,
    /// Runtime that drives the pool; declared last so it drops last.
    runtime: DbRuntime,
}

impl Drop for Inner {
    /// Closes the pool on the storage runtime before the runtime stops.
    fn drop(&mut self) {
        if let Some(handle) = self.runtime.handle() {
            let pool = self.pool.clone();
            let _ = block_on_handle(handle, async move { pool.close().await });
        }
    }
}

/// SQLx-backed implementation of every Execution repository port.
#[derive(Clone)]
pub struct SqlStore {
    /// Shared state.
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SqlStore {
    /// Writes the backend without the connection URL.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SqlStore")
            .field("backend", &self.inner.backend)
            .finish_non_exhaustive()
    }
}

/// Runs `fut` on `handle` and waits for it on the calling thread.
fn block_on_handle<F>(handle: &tokio::runtime::Handle, fut: F) -> Result<F::Output, StorageError>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    handle.spawn(async move {
        // The receiver only disappears when the caller gave up.
        let _ = sender.send(fut.await);
    });
    receiver.recv().map_err(|_| StorageError::Stopped)
}

impl SqlStore {
    /// Connects to the database named by `url` (SQLAlchemy or SQLx form),
    /// stamping rows the ports do not time with `clock`.
    ///
    /// A file SQLite database and its parent directory are created when
    /// missing and use WAL with a 10 s busy timeout, like the Python
    /// service. An in-memory database lives on one shared connection.
    /// Tables are not created; call [`SqlStore::migrate`].
    ///
    /// # Errors
    ///
    /// An unsupported URL, an unusable path or a failed connection.
    pub fn connect(url: &str, clock: Arc<dyn Clock>) -> Result<Self, StorageError> {
        static DRIVERS: Once = Once::new();
        DRIVERS.call_once(install_default_drivers);
        let cwd = std::env::current_dir().map_err(|err| {
            StorageError::Invalid(format!("working directory unavailable: {err}"))
        })?;
        let target = Target::parse(url, &cwd)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(STORAGE_THREADS)
            .thread_name("execution-store")
            .enable_all()
            .build()
            .map_err(|err| StorageError::Invalid(format!("storage runtime: {err}")))?;
        let runtime = DbRuntime(Some(runtime));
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
                        StorageError::Invalid(format!("cannot create database directory: {err}"))
                    })?;
                }
                (
                    Backend::Sqlite,
                    options
                        .max_connections(MAX_CONNECTIONS)
                        // Opening a file can stall for a long time on a
                        // saturated disk (fsync at WAL setup); Python's
                        // sqlite3 waits indefinitely.
                        .acquire_timeout(Duration::from_secs(SQLITE_ACQUIRE_TIMEOUT_S))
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
        let connect_url = target.sqlx_url();
        let stored_target = target.clone();
        let handle = runtime.handle().ok_or(StorageError::Stopped)?.clone();
        let pool = block_on_handle(&handle, async move { options.connect(&connect_url).await })??;
        Ok(Self {
            inner: Arc::new(Inner {
                pool,
                backend,
                clock,
                writer: Mutex::new(()),
                target: stored_target,
                fence: RwLock::new(None),
                runtime,
            }),
        })
    }

    /// Brings the database to the newest Execution schema version with the
    /// migrations shared with the Python service (see [`MIGRATIONS`]):
    /// tables, indexes and the triggers that keep `audit_events`
    /// append-only.
    ///
    /// A database without a version ledger whose tables match the baseline
    /// (created by either service before versioning) is adopted, never
    /// recreated. Pending migrations run one transaction each under the
    /// migration lock, so services starting together migrate once.
    ///
    /// # Errors
    ///
    /// [`StorageError::Schema`] when the database is newer than this
    /// release, an applied migration changed or the database is not an
    /// Execution database (the service must not start then), or a
    /// statement the database rejects.
    pub fn migrate(&self) -> Result<MigrationOutcome, StorageError> {
        let dialect = match self.inner.backend {
            Backend::Sqlite => joseph_schema_migrations::Dialect::Sqlite,
            Backend::Postgres => joseph_schema_migrations::Dialect::Postgres,
        };
        let now_ms = self.inner.clock.now_ms();
        let pool = self.inner.pool.clone();
        let outcome = self.block(async move {
            let mut conn = pool.acquire().await?;
            joseph_schema_migrations::migrate(&mut conn, dialect, &MIGRATIONS, APPLIED_BY, now_ms)
                .await
        })??;
        Ok(outcome)
    }

    /// Returns the database engine of this store.
    pub fn backend(&self) -> Backend {
        self.inner.backend
    }

    /// Closes every pooled connection.
    pub fn close(&self) {
        let pool = self.inner.pool.clone();
        let _ = self.block(async move { pool.close().await });
    }

    /// Runs `fut` on the storage runtime and waits for its output.
    fn block<F>(&self, fut: F) -> Result<F::Output, StorageError>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let handle = self.inner.runtime.handle().ok_or(StorageError::Stopped)?;
        block_on_handle(handle, fut)
    }

    /// Returns the time source of the store.
    pub(crate) fn clock(&self) -> &Arc<dyn Clock> {
        &self.inner.clock
    }

    /// Takes the process-wide unit-of-work lock.
    fn writer(&self) -> MutexGuard<'_, ()> {
        self.inner
            .writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `work` in one transaction over the concrete unit of work: it
    /// commits when `work` returns `Ok` and no statement failed, and rolls
    /// back otherwise.
    ///
    /// # Errors
    ///
    /// The error of `work`, the first storage failure, or a failed commit.
    pub fn transact_sql<R>(
        &self,
        work: impl FnOnce(&mut SqlUnitOfWork<'_>) -> PortResult<R>,
    ) -> PortResult<R> {
        let _guard = self.writer();
        let pool = self.inner.pool.clone();
        let tx = self
            .block(async move { pool.begin().await })?
            .map_err(StorageError::from)?;
        let mut uow = SqlUnitOfWork::new(self, tx);
        let result = work(&mut uow);
        let (tx, failure) = uow.finish();
        let Some(tx) = tx else {
            return Err(failure.unwrap_or_else(|| StorageError::Stopped.into()));
        };
        match (result, failure) {
            (Ok(value), None) => {
                let fence = *self
                    .inner
                    .fence
                    .read()
                    .unwrap_or_else(PoisonError::into_inner);
                self.block(async move {
                    let mut tx = tx;
                    if let Some(fence) = fence {
                        // Fencing: commit only while this process is the writer.
                        if !fence.holds(&mut tx).await? {
                            let _ = tx.rollback().await;
                            return Ok(Err(StorageError::Invalid(
                                "the execution writer lock was lost; nothing was committed".into(),
                            )));
                        }
                    }
                    tx.commit().await.map(Ok)
                })?
                .map_err(StorageError::from)??;
                Ok(value)
            }
            (Ok(_), Some(err)) | (Err(err), _) => {
                // A failed rollback leaves nothing committed either.
                let _ = self.block(async move { tx.rollback().await });
                Err(err)
            }
        }
    }

    /// Lists up to `limit` audit records of `tenant_id` (of `account_id`
    /// when given), newest first, and verifies the tenant's whole chain, in
    /// one transaction (Python `GET /v1/audit/events`).
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn audit_page(
        &self,
        tenant_id: &str,
        account_id: Option<&str>,
        limit: usize,
    ) -> PortResult<(Vec<AuditEvent>, bool)> {
        self.transact_sql(|uow| {
            let events = uow.audit_list(tenant_id, account_id, limit);
            let chain = uow.audit().chain(tenant_id);
            let valid = joseph_execution_core::domain::audit::verify_chain(&chain);
            Ok((events, valid))
        })
    }

    /// Lists the deployments of `tenant_id` for `strategy_version_id`,
    /// oldest first (Python `deployments.list` with a strategy filter).
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn deployments_for_strategy(
        &self,
        tenant_id: &str,
        strategy_version_id: &str,
    ) -> PortResult<Vec<Deployment>> {
        self.transact_sql(|uow| Ok(uow.deployments_for_strategy(tenant_id, strategy_version_id)))
    }

    /// Counts the rows of every Execution table, in [`TABLES`] order.
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn table_counts(&self) -> PortResult<Vec<(String, i64)>> {
        self.transact_sql(|uow| Ok(uow.table_counts()))
    }
}

/// Runs the future `fut` on `store`'s runtime; for the unit of work.
pub(crate) fn run_blocking<F>(store: &SqlStore, fut: F) -> Result<F::Output, StorageError>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    store.block(fut)
}

/// Executes `stmt` in `tx`; returns the transaction back with the result.
pub(crate) async fn tx_execute(
    mut tx: Transaction<'static, Any>,
    stmt: Stmt,
) -> (Transaction<'static, Any>, Result<u64, sqlx::Error>) {
    let result = execute_on(&mut tx, &stmt).await;
    (tx, result)
}

/// Executes `stmt` in `tx` inside a savepoint; `Ok(false)` reports a unique
/// violation.
pub(crate) async fn tx_execute_unique(
    mut tx: Transaction<'static, Any>,
    stmt: Stmt,
) -> (Transaction<'static, Any>, Result<bool, sqlx::Error>) {
    let result = execute_unique_on(&mut tx, &stmt).await;
    (tx, result)
}

/// Fetches the rows of `stmt` in `tx`.
pub(crate) async fn tx_fetch(
    mut tx: Transaction<'static, Any>,
    stmt: Stmt,
) -> (
    Transaction<'static, Any>,
    Result<Vec<Vec<Cell>>, sqlx::Error>,
) {
    let result = fetch_on(&mut tx, &stmt).await;
    (tx, result)
}

impl Store for SqlStore {
    /// Runs `work` in one SQL transaction (see [`SqlStore::transact_sql`]).
    fn transact<R>(
        &self,
        work: impl FnOnce(&mut dyn UnitOfWork) -> PortResult<R>,
    ) -> PortResult<R> {
        self.transact_sql(|uow| work(uow))
    }
}
