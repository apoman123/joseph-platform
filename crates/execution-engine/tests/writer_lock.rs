// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Cross-process single-writer lock: real `joseph-execution-engine` and
//! Python `uvicorn joseph_execution.bootstrap:create_application`
//! processes on one database, in every order, refuse to start while
//! another engine is the writer and start once it is gone; on PostgreSQL
//! (`JOSEPH_TEST_POSTGRES_URL`) each schema has its own writer, and a lost
//! lock session fences every later commit and calls the loss hook. The
//! PostgreSQL append-only audit triggers are checked here too.

mod support;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use joseph_execution_core::memory::ManualClock;
#[cfg(unix)]
use joseph_execution_engine::storage::lock_file_path;
use joseph_execution_engine::storage::{SqlStore, WriterLockError};
use sqlx::{AssertSqlSafe, Connection, Executor, Row};
use support::{START_MS, TempDir, python, repository_root, sqlite_url};

/// How long a process gets to become healthy or exit.
const STARTUP: Duration = Duration::from_secs(90);

/// Returns a free loopback port.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Checks whether `GET /health` on `port` answers 200.
fn healthy(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if stream
        .write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut head = [0_u8; 12];
    stream.read_exact(&mut head).is_ok() && head.ends_with(b"200")
}

/// What a started engine did.
#[derive(Debug)]
enum Outcome {
    /// It answers `/health`.
    Healthy,
    /// It exited with this status.
    Exited(ExitStatus),
}

/// One engine process in its own process group.
struct Engine {
    /// The process.
    child: Child,
    /// Its port.
    port: u16,
    /// Its log (stdout and stderr).
    log: PathBuf,
}

impl Engine {
    /// Starts `command` (which must listen on `port`) with the engine
    /// environment for `database_url`, logging to `dir/<name>.log`.
    fn start(mut command: Command, port: u16, database_url: &str, dir: &Path, name: &str) -> Self {
        let log = dir.join(format!("{name}.log"));
        let file = std::fs::File::create(&log).unwrap();
        // The Unix process group and its Windows analogue keep `stop` able
        // to signal the whole tree (the Python engine spawns worker
        // processes of its own).
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(0x0000_0200); // CREATE_NEW_PROCESS_GROUP
        let child = command
            .env("JOSEPH_ENV", "development")
            .env("JOSEPH_DATABASE_URL", database_url)
            .env("JOSEPH_BACKGROUND_TASKS", "true")
            .env(
                "JOSEPH_VAULT_MASTER_KEY",
                "a2tra2tra2tra2tra2tra2tra2tra2tra2tra2tra2s=",
            )
            .env_remove("VIRTUAL_ENV")
            .stdin(Stdio::null())
            .stdout(Stdio::from(file.try_clone().unwrap()))
            .stderr(Stdio::from(file))
            .spawn()
            .unwrap();
        Self { child, port, log }
    }

    /// Starts the Rust binary on `database_url`.
    fn rust(database_url: &str, dir: &Path, name: &str) -> Self {
        let port = free_port();
        let mut command = Command::new(env!("CARGO_BIN_EXE_joseph-execution-engine"));
        command.env("JOSEPH_EXECUTION_BIND", format!("127.0.0.1:{port}"));
        Self::start(command, port, database_url, dir, name)
    }

    /// Starts the Python service on `database_url`, `None` without a
    /// Python environment.
    fn python(database_url: &str, dir: &Path, name: &str) -> Option<Self> {
        let mut command = python()?;
        let port = free_port();
        command
            .current_dir(repository_root().join("joseph-execution-engine"))
            .args([
                "-m",
                "uvicorn",
                "joseph_execution.bootstrap:create_application",
                "--factory",
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--log-level",
                "warning",
            ]);
        Some(Self::start(command, port, database_url, dir, name))
    }

    /// Waits until the engine is healthy or has exited.
    fn outcome(&mut self) -> Outcome {
        let deadline = Instant::now() + STARTUP;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Outcome::Exited(status);
            }
            if healthy(self.port) {
                return Outcome::Healthy;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        panic!(
            "{} neither started nor exited: {}",
            self.log.display(),
            self.log_text()
        );
    }

    /// Returns the log.
    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Asserts that the engine became healthy.
    fn assert_healthy(&mut self) {
        let outcome = self.outcome();
        assert!(
            matches!(outcome, Outcome::Healthy),
            "{outcome:?}: {}",
            self.log_text()
        );
    }

    /// Asserts that the engine refused to start because another engine is
    /// the writer.
    fn assert_refused(&mut self) {
        let outcome = self.outcome();
        assert!(
            matches!(outcome, Outcome::Exited(status) if !status.success()),
            "{outcome:?}: {}",
            self.log_text()
        );
        assert!(
            self.log_text()
                .contains("another Execution engine is the writer of this database"),
            "{}",
            self.log_text()
        );
    }

    /// Stops the engine: its Unix process group takes TERM, then KILL;
    /// Windows has no signals, so `taskkill /T /F` brings the whole tree
    /// down like the group kill, under the same wait deadline.
    fn stop(&mut self) {
        #[cfg(unix)]
        {
            let group = format!("-{}", self.child.id());
            for signal in ["-TERM", "-KILL"] {
                let _ = Command::new("kill")
                    .args([signal, "--", &group])
                    .stderr(Stdio::null())
                    .status();
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline {
                    if self.child.try_wait().unwrap().is_some() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        #[cfg(windows)]
        {
            let pid = self.child.id().to_string();
            let _ = Command::new("taskkill")
                .args(["/PID", &pid, "/T", "/F"])
                .stderr(Stdio::null())
                .status();
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if self.child.try_wait().unwrap().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let _ = self.child.wait();
    }
}

impl Drop for Engine {
    /// Stops the engine.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts `first`, checks that `second` is refused while it runs, stops
/// `first` and checks that `second` then starts.
fn interlock(first: impl Fn(&str) -> Option<Engine>, second: impl Fn(&str) -> Option<Engine>) {
    let Some(mut writer) = first("first") else {
        return;
    };
    writer.assert_healthy();
    let Some(mut refused) = second("refused") else {
        return;
    };
    refused.assert_refused();
    writer.stop();
    let Some(mut next) = second("second") else {
        return;
    };
    next.assert_healthy();
}

/// Checks two Rust processes on one SQLite file, and the lock file.
#[test]
fn two_rust_engines_never_share_a_sqlite_database() {
    let dir = TempDir::new("writer-lock-rust");
    let url = sqlite_url(&dir.file("execution.db"));
    let mut writer = Engine::rust(&url, &dir.0, "rust-a");
    writer.assert_healthy();
    // Windows' `File::try_lock` locks through the mandatory `LockFileEx`:
    // the writer's exclusive range lock makes the lock file unreadable
    // from this process (ERROR_LOCK_VIOLATION), so checking the holder's
    // content only works where `flock` is advisory.
    #[cfg(unix)]
    {
        let holder =
            std::fs::read_to_string(lock_file_path(&dir.file("execution.db")).unwrap()).unwrap();
        assert_eq!(holder, format!("{} rust\n", writer.child.id()));
    }
    let mut refused = Engine::rust(&url, &dir.0, "rust-b");
    refused.assert_refused();
    // The refused engine reads the holder's description the same way; on
    // Windows that read fails under the mandatory lock, so its message
    // falls back to naming the lock file instead of the holder's pid.
    #[cfg(unix)]
    assert!(
        refused
            .log_text()
            .contains(&format!("pid {} rust", writer.child.id()))
    );
    writer.stop();
    let mut next = Engine::rust(&url, &dir.0, "rust-c");
    next.assert_healthy();
    // Another database is another writer.
    let mut other = Engine::rust(&sqlite_url(&dir.file("other.db")), &dir.0, "rust-d");
    other.assert_healthy();
}

/// Checks that a Python writer keeps a Rust engine out and the reverse.
#[test]
fn python_and_rust_engines_interlock_on_sqlite() {
    let dir = TempDir::new("writer-lock-mixed");
    let url = sqlite_url(&dir.file("python-first.db"));
    interlock(
        |name| Engine::python(&url, &dir.0, &format!("py-{name}")),
        |name| Some(Engine::rust(&url, &dir.0, &format!("rs-{name}"))),
    );
    let url = sqlite_url(&dir.file("rust-first.db"));
    interlock(
        |name| Some(Engine::rust(&url, &dir.0, &format!("rs-{name}"))),
        |name| Engine::python(&url, &dir.0, &format!("py-{name}")),
    );
}

/// Checks that two Python processes interlock too.
#[test]
fn two_python_engines_interlock_on_sqlite() {
    let dir = TempDir::new("writer-lock-python");
    let url = sqlite_url(&dir.file("execution.db"));
    interlock(
        |name| Engine::python(&url, &dir.0, &format!("py-{name}")),
        |name| Engine::python(&url, &dir.0, &format!("py2-{name}")),
    );
}

/// A PostgreSQL schema that is dropped afterwards.
struct Schema {
    /// Server URL.
    admin: String,
    /// Schema name.
    name: String,
    /// URL scoped to the schema.
    url: String,
}

impl Schema {
    /// Creates schema `label` on the server of `JOSEPH_TEST_POSTGRES_URL`,
    /// `None` when unset.
    async fn create(label: &str) -> Option<Self> {
        let Ok(admin) = std::env::var("JOSEPH_TEST_POSTGRES_URL") else {
            eprintln!("skipping PostgreSQL: JOSEPH_TEST_POSTGRES_URL is unset");
            return None;
        };
        let name = format!("joseph_lock_{label}_{}", std::process::id());
        let mut conn = sqlx::PgConnection::connect(&admin).await.unwrap();
        conn.execute(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {name} CASCADE; CREATE SCHEMA {name}"
        )))
        .await
        .unwrap();
        conn.close().await.unwrap();
        let separator = if admin.contains('?') { '&' } else { '?' };
        let url = format!("{admin}{separator}options=-c%20search_path%3D{name}");
        Some(Self { admin, name, url })
    }

    /// Terminates every session holding this schema's writer lock.
    async fn terminate_holder(&self) -> usize {
        let mut conn = sqlx::PgConnection::connect(&self.admin).await.unwrap();
        let rows = sqlx::query(
            "SELECT pg_terminate_backend(pid) FROM pg_locks WHERE locktype = 'advisory' \
             AND granted AND objsubid = 2 AND classid::bigint = 1246712645 \
             AND objid::bigint = (hashtext($1)::bigint & 4294967295)",
        )
        .bind(&self.name)
        .fetch_all(&mut conn)
        .await
        .unwrap();
        conn.close().await.unwrap();
        rows.iter().filter(|row| row.get::<bool, _>(0)).count()
    }

    /// Drops the schema.
    async fn drop_now(&self) {
        let mut conn = sqlx::PgConnection::connect(&self.admin).await.unwrap();
        conn.execute(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {} CASCADE",
            self.name
        )))
        .await
        .unwrap();
        conn.close().await.unwrap();
    }
}

/// Connects a migrated store to `url`.
fn store(url: &str) -> SqlStore {
    let store = SqlStore::connect(url, Arc::new(ManualClock::new(START_MS))).unwrap();
    store.migrate().unwrap();
    store
}

/// Checks on PostgreSQL: one writer per schema, a second lock refused, a
/// lost lock session fences every later commit and calls the hook, and
/// the lock can then be taken by another store.
#[tokio::test(flavor = "multi_thread")]
async fn postgres_lock_is_per_schema_and_fenced() {
    let Some(schema) = Schema::create("fence").await else {
        return;
    };
    let Some(other) = Schema::create("other").await else {
        return;
    };
    let (url, other_url) = (schema.url.clone(), other.url.clone());
    let terminated = {
        let lost = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&lost);
        let (first, lock) = tokio::task::spawn_blocking(move || {
            let first = store(&url);
            let lock = first
                .acquire_writer_lock(
                    "rust",
                    Duration::from_millis(200),
                    Arc::new(move || flag.store(true, Ordering::SeqCst)),
                )
                .unwrap();
            first.table_counts().unwrap();
            let second = store(&url);
            let refused =
                second.acquire_writer_lock("rust", Duration::from_secs(2), Arc::new(|| {}));
            assert!(
                matches!(refused, Err(WriterLockError::Held { .. })),
                "{refused:?}"
            );
            let neighbour = store(&other_url);
            let _other_lock = neighbour
                .acquire_writer_lock("rust", Duration::from_secs(2), Arc::new(|| {}))
                .expect("another schema has its own writer");
            (first, lock)
        })
        .await
        .unwrap();
        let terminated = schema.terminate_holder().await;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !lost.load(Ordering::SeqCst) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(lost.load(Ordering::SeqCst), "the loss hook runs");
        let url = schema.url.clone();
        tokio::task::spawn_blocking(move || {
            let fenced = first.table_counts();
            assert!(fenced.is_err(), "a fenced store commits nothing");
            let next = store(&url);
            let _lock = next
                .acquire_writer_lock("rust", Duration::from_secs(2), Arc::new(|| {}))
                .expect("the lock is free once its session is gone");
            next.table_counts().unwrap();
            drop(lock);
        })
        .await
        .unwrap();
        terminated
    };
    schema.drop_now().await;
    other.drop_now().await;
    assert_eq!(terminated, 1);
}

/// Checks two Rust processes (and Python with a PostgreSQL driver) on one
/// PostgreSQL schema.
#[tokio::test(flavor = "multi_thread")]
async fn engines_interlock_on_postgres() {
    let Some(schema) = Schema::create("procs").await else {
        return;
    };
    let url = schema.url.clone();
    let dir = TempDir::new("writer-lock-pg");
    let python_pg = python_has_postgres_driver();
    let work_dir = dir.0.clone();
    tokio::task::spawn_blocking(move || {
        interlock(
            |name| Some(Engine::rust(&url, &work_dir, &format!("rs-{name}"))),
            |name| Some(Engine::rust(&url, &work_dir, &format!("rs2-{name}"))),
        );
        if python_pg {
            let py_url = url.replacen("postgres://", "postgresql+psycopg://", 1);
            interlock(
                |name| Some(Engine::rust(&url, &work_dir, &format!("rs3-{name}"))),
                |name| Engine::python(&py_url, &work_dir, &format!("py-{name}")),
            );
            interlock(
                |name| Engine::python(&py_url, &work_dir, &format!("py2-{name}")),
                |name| Some(Engine::rust(&url, &work_dir, &format!("rs4-{name}"))),
            );
        } else {
            eprintln!("skipping Python on PostgreSQL: no psycopg in the Python environment");
        }
    })
    .await
    .unwrap();
    schema.drop_now().await;
}

/// Checks whether the Execution Python environment can import psycopg.
fn python_has_postgres_driver() -> bool {
    let Some(mut command) = python() else {
        return false;
    };
    command
        .current_dir(repository_root())
        .args(["-c", "import psycopg"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Checks that PostgreSQL refuses UPDATE, DELETE and TRUNCATE of audit
/// rows, like the SQLite triggers (`storage.rs`), also after a second
/// migration.
#[tokio::test(flavor = "multi_thread")]
async fn postgres_audit_rows_are_append_only() {
    let Some(schema) = Schema::create("audit").await else {
        return;
    };
    let url = schema.url.clone();
    tokio::task::spawn_blocking(move || {
        store(&url).migrate().unwrap();
        let engine = joseph_execution_engine::app::Engine::build(
            joseph_execution_engine::config::Settings {
                database_url: url.clone(),
                ..joseph_execution_engine::config::Settings::for_tests()
            },
            joseph_execution_engine::app::Overrides {
                clock: Some(Arc::new(ManualClock::new(START_MS))),
                ..joseph_execution_engine::app::Overrides::default()
            },
        )
        .unwrap();
        engine.accounts.ensure_paper_account("tenant-a").unwrap();
    })
    .await
    .unwrap();
    let mut conn = sqlx::PgConnection::connect(&schema.url).await.unwrap();
    let rows: i64 = sqlx::query("SELECT COUNT(*) FROM audit_events")
        .fetch_one(&mut conn)
        .await
        .unwrap()
        .get(0);
    assert!(rows > 0, "provisioning is audited");
    for statement in [
        "UPDATE audit_events SET actor = 'x'",
        "DELETE FROM audit_events",
        "TRUNCATE audit_events",
    ] {
        let refused = conn.execute(statement).await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|err| err.to_string().contains("append-only")),
            "{statement}: {refused:?}"
        );
    }
    conn.close().await.unwrap();
    schema.drop_now().await;
}
