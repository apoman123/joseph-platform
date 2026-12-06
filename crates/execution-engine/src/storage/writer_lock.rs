// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Cross-process single-writer lock of an Execution database, shared with
//! the Python service (`adapters/persistence/writer_lock.py`), so two
//! Execution processes, Python or Rust in any mix, never both write one
//! database.
//!
//! | Backend | Lock | Released |
//! | --- | --- | --- |
//! | SQLite file | exclusive `flock(2)` on `<realpath of the database>.writer-lock`, which holds `<pid> <engine>` of the holder | when the holder exits or drops the lock |
//! | PostgreSQL | session advisory lock `pg_try_advisory_lock(1246712645, hashtext(coalesce(current_schema(), '')))` on a dedicated connection, so each schema of one database has its own writer | when that connection closes |
//! | SQLite in memory | none (private to the process) | — |
//!
//! Acquisition never waits: a held lock fails the start with the holder's
//! description. On PostgreSQL the lock lives on a server session that can
//! be lost (network failure, `pg_terminate_backend`), so it is fenced
//! twice: every unit of work checks, inside its own transaction and just
//! before it commits, that the lock session still holds the lock, and
//! rolls back otherwise; and a monitor checks the session every
//! [`MONITOR_INTERVAL`] and calls the owner's `on_lost` hook (the binary
//! exits) when it is gone.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use sqlx::{Any, AnyConnection, Connection, Row, Transaction};

use super::url::Target;
use super::{SqlStore, StorageError};

/// First key of the advisory lock (`"JOSE"` in ASCII), shared with Python.
pub const ADVISORY_CLASS: i64 = 1_246_712_645;
/// Suffix of the SQLite lock file, shared with Python.
pub const LOCK_FILE_SUFFIX: &str = ".writer-lock";
/// Interval of the PostgreSQL lock-session check.
pub const MONITOR_INTERVAL: Duration = Duration::from_secs(2);

/// Statement that takes the advisory lock; answers 1 when taken.
const TRY_LOCK_SQL: &str = "SELECT CASE WHEN pg_try_advisory_lock(1246712645, \
                            hashtext(coalesce(current_schema(), ''))) THEN 1 ELSE 0 END";
/// Statement that reads the lock's keys and the session id after taking it.
const KEYS_SQL: &str = "SELECT classid::bigint, objid::bigint, pg_backend_pid()::bigint \
                        FROM pg_locks WHERE locktype = 'advisory' AND granted \
                        AND objsubid = 2 AND classid::bigint = 1246712645 \
                        AND pid = pg_backend_pid()";
/// Statement that counts the sessions holding the lock as `$3` (0 or 1).
const FENCE_SQL: &str = "SELECT COUNT(*) FROM pg_locks WHERE locktype = 'advisory' AND granted \
                         AND objsubid = 2 AND classid::bigint = $1 AND objid::bigint = $2 \
                         AND pid::bigint = $3 \
                         AND database = (SELECT oid FROM pg_database \
                         WHERE datname = current_database())";

/// Failure to take the writer lock.
#[derive(Debug, thiserror::Error)]
pub enum WriterLockError {
    /// Another process holds the lock.
    #[error(
        "another Execution engine is the writer of this database ({holder}); stop it before \
         starting this one"
    )]
    Held {
        /// What is known about the holder.
        holder: String,
    },
    /// The lock could not be taken for another reason.
    #[error("cannot take the execution writer lock: {0}")]
    Failed(String),
}

impl From<StorageError> for WriterLockError {
    /// Wraps a storage failure.
    fn from(err: StorageError) -> Self {
        Self::Failed(err.to_string())
    }
}

/// Keys and session of a held PostgreSQL advisory lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fence {
    /// `pg_locks.classid`.
    class: i64,
    /// `pg_locks.objid` (hash of the schema).
    object: i64,
    /// Backend id of the lock session.
    pid: i64,
}

impl Fence {
    /// Checks inside `tx`, just before it commits, that the lock session
    /// still holds the lock.
    ///
    /// # Errors
    ///
    /// The check query fails.
    pub(crate) async fn holds(
        &self,
        tx: &mut Transaction<'static, Any>,
    ) -> Result<bool, sqlx::Error> {
        let row = sqlx::query(FENCE_SQL)
            .bind(self.class)
            .bind(self.object)
            .bind(self.pid)
            .fetch_one(&mut **tx)
            .await?;
        Ok(row.try_get::<i64, _>(0)? == 1)
    }

    /// Checks on the lock session `conn` that it still holds the lock.
    ///
    /// # Errors
    ///
    /// The session is gone or the query fails.
    async fn held_by(&self, conn: &mut AnyConnection) -> Result<bool, sqlx::Error> {
        let row = sqlx::query(FENCE_SQL)
            .bind(self.class)
            .bind(self.object)
            .bind(self.pid)
            .fetch_one(conn)
            .await?;
        Ok(row.try_get::<i64, _>(0)? == 1)
    }
}

/// What holds the lock.
enum Held {
    /// In-memory SQLite: nothing to share.
    Private,
    /// The locked SQLite lock file (closing it releases the lock).
    File {
        /// Open lock file.
        _file: File,
        /// Its path.
        path: PathBuf,
    },
    /// The PostgreSQL monitor task, which owns the lock session.
    Postgres {
        /// Stops the monitor, which then closes the session.
        stop: Option<tokio::sync::oneshot::Sender<()>>,
    },
}

/// A held writer lock; dropping it releases the lock.
pub struct WriterLock {
    /// The held resource.
    held: Held,
}

impl std::fmt::Debug for WriterLock {
    /// Writes the kind of lock.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match &self.held {
            Held::Private => "private",
            Held::File { .. } => "file",
            Held::Postgres { .. } => "postgres",
        };
        f.debug_struct("WriterLock").field("kind", &kind).finish()
    }
}

impl WriterLock {
    /// Returns the SQLite lock file, if the lock is one.
    pub fn file(&self) -> Option<&Path> {
        match &self.held {
            Held::File { path, .. } => Some(path),
            _ => None,
        }
    }
}

impl Drop for WriterLock {
    /// Releases the lock: closes the file, or stops the monitor, which
    /// unlocks and closes the session.
    fn drop(&mut self) {
        if let Held::Postgres { stop } = &mut self.held
            && let Some(stop) = stop.take()
        {
            let _ = stop.send(());
        }
    }
}

/// Returns the lock file of the SQLite database at `database`.
///
/// # Errors
///
/// The database path cannot be resolved.
pub fn lock_file_path(database: &Path) -> Result<PathBuf, WriterLockError> {
    let real = std::fs::canonicalize(database)
        .map_err(|err| WriterLockError::Failed(format!("cannot resolve the database: {err}")))?;
    let mut name = real.into_os_string();
    name.push(LOCK_FILE_SUFFIX);
    Ok(PathBuf::from(name))
}

/// Locks the SQLite lock file of `database` for `engine`.
fn lock_file(database: &Path, engine: &str) -> Result<WriterLock, WriterLockError> {
    let path = lock_file_path(database)?;
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|err| WriterLockError::Failed(format!("cannot open the lock file: {err}")))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let mut holder = String::new();
            let _ = file.read_to_string(&mut holder);
            let holder = holder.trim();
            return Err(WriterLockError::Held {
                holder: if holder.is_empty() {
                    format!("lock file {}", path.display())
                } else {
                    format!("pid {holder}, lock file {}", path.display())
                },
            });
        }
        Err(TryLockError::Error(err)) => {
            return Err(WriterLockError::Failed(format!("flock failed: {err}")));
        }
    }
    // Diagnostics only: who holds the lock.
    let _ = file.set_len(0);
    let _ = file.seek(SeekFrom::Start(0));
    let _ = writeln!(file, "{} {engine}", std::process::id());
    let _ = file.flush();
    Ok(WriterLock {
        held: Held::File { _file: file, path },
    })
}

/// Takes the advisory lock on a new session to `url`; returns the session
/// and the fence, or the holder's description.
async fn lock_postgres(url: String) -> Result<(AnyConnection, Fence), WriterLockError> {
    let mut conn = AnyConnection::connect(&url)
        .await
        .map_err(|err| WriterLockError::from(StorageError::from(err)))?;
    let taken: i32 = sqlx::query(TRY_LOCK_SQL)
        .fetch_one(&mut conn)
        .await
        .and_then(|row| row.try_get(0))
        .map_err(|err| WriterLockError::from(StorageError::from(err)))?;
    if taken != 1 {
        let holder = sqlx::query(
            "SELECT string_agg(pid::text || ' ' || coalesce(application_name, ''), ', ') \
             FROM pg_stat_activity WHERE pid IN (SELECT pid FROM pg_locks \
             WHERE locktype = 'advisory' AND granted AND objsubid = 2 \
             AND classid::bigint = 1246712645 \
             AND objid::bigint = (hashtext(coalesce(current_schema(), ''))::bigint & 4294967295))",
        )
        .fetch_one(&mut conn)
        .await
        .ok()
        .and_then(|row| row.try_get::<Option<String>, _>(0).ok().flatten())
        .unwrap_or_default();
        let _ = conn.close().await;
        return Err(WriterLockError::Held {
            holder: format!("PostgreSQL advisory lock, backend {holder}")
                .trim_end()
                .to_owned(),
        });
    }
    let row = sqlx::query(KEYS_SQL)
        .fetch_one(&mut conn)
        .await
        .map_err(|err| WriterLockError::from(StorageError::from(err)))?;
    let fence = Fence {
        class: row
            .try_get(0)
            .map_err(|err| WriterLockError::from(StorageError::from(err)))?,
        object: row
            .try_get(1)
            .map_err(|err| WriterLockError::from(StorageError::from(err)))?,
        pid: row
            .try_get(2)
            .map_err(|err| WriterLockError::from(StorageError::from(err)))?,
    };
    Ok((conn, fence))
}

/// Watches the lock session `conn` every `interval` until `stop` fires
/// (then unlocks and closes it) or the session loses the lock (then calls
/// `on_lost`).
async fn monitor(
    mut conn: AnyConnection,
    fence: Fence,
    interval: Duration,
    mut stop: tokio::sync::oneshot::Receiver<()>,
    on_lost: Arc<dyn Fn() + Send + Sync>,
) {
    loop {
        tokio::select! {
            _ = &mut stop => {
                let _ = sqlx::query("SELECT pg_advisory_unlock_all()").execute(&mut conn).await;
                let _ = conn.close().await;
                return;
            }
            () = tokio::time::sleep(interval) => {}
        }
        if !matches!(fence.held_by(&mut conn).await, Ok(true)) {
            on_lost();
            return;
        }
    }
}

impl SqlStore {
    /// Takes the cross-process writer lock of this store's database for
    /// `engine` (`"rust"` in this service), checking a PostgreSQL lock
    /// session every `interval` and calling `on_lost` once if it is lost.
    /// From then on every unit of work on PostgreSQL commits only while the
    /// lock is held.
    ///
    /// # Errors
    ///
    /// [`WriterLockError::Held`] when another process holds the lock, else
    /// [`WriterLockError::Failed`].
    pub fn acquire_writer_lock(
        &self,
        engine: &str,
        interval: Duration,
        on_lost: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<WriterLock, WriterLockError> {
        match &self.inner.target {
            Target::SqliteMemory => Ok(WriterLock {
                held: Held::Private,
            }),
            Target::SqliteFile(path) => lock_file(path, engine),
            Target::Postgres(_) => {
                let url = self.inner.target.sqlx_url();
                let (conn, fence) = self.block(lock_postgres(url))??;
                *self
                    .inner
                    .fence
                    .write()
                    .unwrap_or_else(PoisonError::into_inner) = Some(fence);
                let (stop, stopped) = tokio::sync::oneshot::channel();
                let handle = self
                    .inner
                    .runtime
                    .handle()
                    .ok_or(WriterLockError::Failed("storage runtime stopped".into()))?;
                handle.spawn(monitor(conn, fence, interval, stopped, on_lost));
                Ok(WriterLock {
                    held: Held::Postgres { stop: Some(stop) },
                })
            }
        }
    }
}
