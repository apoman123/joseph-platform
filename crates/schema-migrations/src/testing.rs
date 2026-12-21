// SPDX-License-Identifier: MIT
//! Cross-runtime checks for a database's catalog, shared by the Market and
//! Execution test suites (feature `testing`, for dev-dependencies only).
//!
//! The checks drive the Python migrator through a compatibility tool's
//! `migrate URL` command (`tools/market_store_compat.py`,
//! `tools/execution_store_compat.py`) and compare the result with this
//! crate's runner:
//!
//! * the ladder: a database left at every version by Rust is finished by
//!   Python and equals a new database;
//! * a database migrated by Python equals one migrated by Rust (schema dump,
//!   ledger and, on SQLite, the stored DDL), and each runtime opens the
//!   other's without work;
//! * an unversioned database is adopted the same way by both runtimes;
//! * both runtimes refuse a newer schema and an edited migration.
//!
//! Helpers panic on failure: they are test code.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use sqlx::any::install_default_drivers;
use sqlx::{AnyConnection, AssertSqlSafe, Connection, Executor, Row};

use crate::{Catalog, Dialect, MigrationError, migrate, schema_dump, split_statements};

/// Counter that keeps scratch names unique within a test process.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A database server the checks run on.
#[derive(Clone, Debug)]
pub enum Server {
    /// SQLite files in the temporary directory.
    Sqlite,
    /// The PostgreSQL server at this admin URL; each scratch is a schema.
    Postgres(String),
}

impl Server {
    /// Returns SQLite, plus PostgreSQL when `JOSEPH_TEST_POSTGRES_URL` is set.
    pub fn all() -> Vec<Self> {
        let mut servers = vec![Self::Sqlite];
        if let Ok(url) = std::env::var("JOSEPH_TEST_POSTGRES_URL") {
            servers.push(Self::Postgres(url));
        }
        servers
    }

    /// Returns the dialect of the server.
    pub fn dialect(&self) -> Dialect {
        match self {
            Self::Sqlite => Dialect::Sqlite,
            Self::Postgres(_) => Dialect::Postgres,
        }
    }
}

/// A scratch database: a SQLite file or a PostgreSQL schema.
#[derive(Debug)]
pub struct Scratch {
    /// Dialect of the database.
    pub dialect: Dialect,
    /// SQLx URL.
    sqlx_url: String,
    /// URL for the Python tools (SQLAlchemy form for SQLite).
    python_url: String,
    /// Admin URL and schema to drop on PostgreSQL.
    schema: Option<(String, String)>,
    /// File to remove on SQLite.
    file: Option<PathBuf>,
}

/// Slashes between the `sqlite:` scheme and a file path in the SQLx URL:
/// the `Any` driver parses with `url::Url`, which rejects the backslashes
/// of a Windows path inside an authority ("invalid port number"); the
/// opaque `sqlite:C:\...` form parses and is accepted exactly like
/// `sqlite://C:\...`.
#[cfg(windows)]
const SQLX_URL_SLASHES: &str = "";
/// Two slashes on every platform whose paths carry no backslashes.
#[cfg(not(windows))]
const SQLX_URL_SLASHES: &str = "//";

impl Scratch {
    /// Creates an empty scratch database on `server` named after `label`.
    pub async fn new(server: &Server, label: &str) -> Self {
        install_default_drivers();
        let unique = format!(
            "{label}_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        match server {
            Server::Sqlite => {
                let path = std::env::temp_dir().join(format!("joseph-migrations-{unique}.db"));
                remove_sqlite(&path);
                Self {
                    dialect: Dialect::Sqlite,
                    sqlx_url: format!("sqlite:{SQLX_URL_SLASHES}{}?mode=rwc", path.display()),
                    python_url: format!("sqlite:///{}", path.display()),
                    schema: None,
                    file: Some(path),
                }
            }
            Server::Postgres(admin) => {
                let schema = format!("joseph_migrations_{unique}");
                let mut conn = AnyConnection::connect(admin).await.unwrap();
                conn.execute(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
                    .await
                    .unwrap();
                conn.close().await.unwrap();
                let separator = if admin.contains('?') { '&' } else { '?' };
                let url = format!("{admin}{separator}options=-csearch_path%3D{schema}");
                Self {
                    dialect: Dialect::Postgres,
                    sqlx_url: url.clone(),
                    python_url: url,
                    schema: Some((admin.clone(), schema)),
                    file: None,
                }
            }
        }
    }

    /// Returns the URL the Python tools take.
    pub fn python_url(&self) -> &str {
        &self.python_url
    }

    /// Opens a connection; SQLite waits up to 10 s for another writer.
    pub async fn connect(&self) -> AnyConnection {
        let mut conn = AnyConnection::connect(&self.sqlx_url).await.unwrap();
        if self.dialect == Dialect::Sqlite {
            conn.execute("PRAGMA busy_timeout=10000").await.unwrap();
        }
        conn
    }

    /// Runs `sql` (statements separated as in a migration file).
    pub async fn execute(&self, sql: &str) {
        let mut conn = self.connect().await;
        for statement in split_statements(sql).unwrap() {
            conn.execute(AssertSqlSafe(statement)).await.unwrap();
        }
        conn.close().await.unwrap();
    }

    /// Migrates the database with this crate's runner and `catalog`.
    pub async fn migrate(&self, catalog: &Catalog) -> Result<crate::Outcome, MigrationError> {
        let mut conn = self.connect().await;
        let outcome = migrate(&mut conn, self.dialect, catalog, "rust test", 1_000).await;
        conn.close().await.unwrap();
        outcome
    }

    /// Returns the schema dump of the database.
    pub async fn dump(&self) -> String {
        let mut conn = self.connect().await;
        let dump = schema_dump(&mut conn, self.dialect).await.unwrap();
        conn.close().await.unwrap();
        dump
    }

    /// Returns `(component, version, name, checksum, kind)` of every
    /// ledger row.
    pub async fn ledger(&self) -> Vec<(String, i64, String, String, String)> {
        let mut conn = self.connect().await;
        let rows = sqlx::query(
            "SELECT component, CAST(version AS BIGINT), name, checksum, kind \
             FROM joseph_schema_migrations ORDER BY component, version",
        )
        .fetch_all(&mut conn)
        .await
        .unwrap();
        conn.close().await.unwrap();
        rows.iter()
            .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4)))
            .collect()
    }

    /// Returns the stored DDL of a SQLite database (`type`, `name`, `sql`).
    pub async fn sqlite_master(&self) -> Vec<(String, String, String)> {
        let mut conn = self.connect().await;
        let rows = sqlx::query(
            "SELECT type, name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY type, name",
        )
        .fetch_all(&mut conn)
        .await
        .unwrap();
        conn.close().await.unwrap();
        rows.iter()
            .map(|row| (row.get(0), row.get(1), row.get(2)))
            .collect()
    }

    /// Drops the schema or removes the file.
    pub async fn cleanup(self) {
        if let Some((admin, schema)) = &self.schema {
            let mut conn = AnyConnection::connect(admin).await.unwrap();
            conn.execute(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        if let Some(path) = &self.file {
            remove_sqlite(path);
        }
    }
}

/// Removes the SQLite file `path` with its journal files.
fn remove_sqlite(path: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}

/// A Python compatibility tool with a `migrate URL` command.
#[derive(Debug)]
pub struct PythonTool {
    /// Program and leading arguments that run Python in the project.
    command: Vec<String>,
    /// Repository root, the working directory.
    root: PathBuf,
    /// Script path relative to the root.
    script: String,
}

impl PythonTool {
    /// Finds Python for `project` (its synced `.venv`, else `uv run`) and
    /// the tool `script` under the repository `root`. Returns `None` when
    /// neither exists, or panics when `JOSEPH_REQUIRE_PYTHON_COMPAT=1`.
    pub fn find(root: &Path, project: &str, script: &str) -> Option<Self> {
        let venv = root.join(project).join(".venv/bin/python");
        let command = if venv.is_file() {
            vec![venv.display().to_string()]
        } else if Command::new("uv")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
        {
            ["uv", "run", "--project", project, "python"]
                .map(str::to_owned)
                .to_vec()
        } else {
            assert!(
                std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
                "uv or a synced {project}/.venv is required for the Python checks"
            );
            eprintln!("skipping cross-runtime migration checks: no {project} Python");
            return None;
        };
        Some(Self {
            command,
            root: root.to_owned(),
            script: script.to_owned(),
        })
    }

    /// Runs `migrate URL` on `scratch` and returns the process output.
    pub fn migrate(&self, scratch: &Scratch) -> Output {
        Command::new(&self.command[0])
            .args(&self.command[1..])
            .arg(&self.script)
            .arg("migrate")
            .arg(scratch.python_url())
            .current_dir(&self.root)
            .output()
            .unwrap()
    }

    /// Runs `migrate URL` on `scratch`, asserts success and returns the
    /// `(from, to, stamped)` it printed.
    pub fn migrate_ok(&self, scratch: &Scratch) -> (u64, u64, bool) {
        let output = self.migrate(scratch);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "python migrate failed: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let field = |name: &str| {
            stdout
                .split(&format!("\"{name}\": "))
                .nth(1)
                .and_then(|rest| rest.split([',', '}']).next())
                .unwrap_or_else(|| panic!("no {name} in {stdout}"))
                .trim()
                .to_owned()
        };
        (
            field("from_version").parse().unwrap(),
            field("to_version").parse().unwrap(),
            field("stamped") == "true",
        )
    }

    /// Runs `migrate URL` on `scratch`, asserts failure and returns the
    /// error message.
    pub fn migrate_refused(&self, scratch: &Scratch) -> String {
        let output = self.migrate(scratch);
        assert!(
            !output.status.success(),
            "python migrated a database it should refuse: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        String::from_utf8_lossy(&output.stderr).into_owned()
    }
}

/// Runs every cross-runtime check of `catalog` with `tool` on `server`.
pub async fn check_cross_runtime(catalog: &Catalog, tool: &PythonTool, server: &Server) {
    let latest = catalog.latest();
    let fresh = Scratch::new(server, "fresh_rust").await;
    let outcome = fresh.migrate(catalog).await.unwrap();
    assert_eq!((outcome.from, outcome.to), (0, latest));
    let expected = fresh.dump().await;
    // A dump that missed the tables would make every comparison vacuous.
    for (table, columns) in
        crate::baseline_tables(catalog.get(1).unwrap().sql(server.dialect())).unwrap()
    {
        assert!(expected.contains(&format!("table {table}\n")), "{expected}");
        assert!(expected.contains(&format!("  column {} ", columns[0])));
    }
    assert!(expected.contains("table joseph_schema_migrations\n"));
    let ledger = fresh.ledger().await;

    // The ladder: Rust leaves the database at each version, Python finishes.
    for version in 0..=latest {
        let step = Scratch::new(server, "ladder").await;
        if version > 0 {
            step.migrate(&catalog.up_to(version)).await.unwrap();
        }
        let (from, to, _) = tool.migrate_ok(&step);
        assert_eq!((from, to), (u64::from(version), u64::from(latest)));
        assert_eq!(step.dump().await, expected, "ladder from version {version}");
        step.cleanup().await;
    }

    // Python builds a new database: same schema and ledger, and Rust opens
    // it without work; Python opens the Rust one without work.
    let python = Scratch::new(server, "fresh_python").await;
    assert_eq!(tool.migrate_ok(&python), (0, u64::from(latest), false));
    assert_eq!(python.dump().await, expected, "python and rust schemas");
    assert_eq!(python.ledger().await, ledger);
    if server.dialect() == Dialect::Sqlite {
        assert_eq!(python.sqlite_master().await, fresh.sqlite_master().await);
    }
    let reopened = python.migrate(catalog).await.unwrap();
    assert_eq!((reopened.from, reopened.to), (latest, latest));
    assert_eq!(
        tool.migrate_ok(&fresh),
        (u64::from(latest), u64::from(latest), false)
    );

    // An unversioned database (the baseline without a ledger) is adopted
    // the same way by both runtimes.
    let baseline = catalog.get(1).unwrap().sql(server.dialect());
    let legacy_rust = Scratch::new(server, "legacy_rust").await;
    let legacy_python = Scratch::new(server, "legacy_python").await;
    legacy_rust.execute(baseline).await;
    legacy_python.execute(baseline).await;
    assert!(legacy_rust.migrate(catalog).await.unwrap().stamped);
    assert!(tool.migrate_ok(&legacy_python).2);
    assert_eq!(legacy_rust.dump().await, expected);
    assert_eq!(legacy_python.dump().await, expected);
    assert_eq!(legacy_python.ledger().await[0].4, "stamped");
    legacy_rust.cleanup().await;
    legacy_python.cleanup().await;

    // Both refuse a newer schema (a rollback to an older release) ...
    let mut conn = python.connect().await;
    conn.execute(AssertSqlSafe(format!(
        "INSERT INTO joseph_schema_migrations (component, version, name, checksum, kind, \
         applied_at_ms, applied_by) VALUES ('{}', {}, 'future', '{}', 'applied', 1, 'test')",
        catalog.component,
        latest + 1,
        "0".repeat(64)
    )))
    .await
    .unwrap();
    conn.close().await.unwrap();
    let err = python.migrate(catalog).await.unwrap_err();
    assert!(matches!(err, MigrationError::NewerSchema { .. }), "{err:?}");
    let message = tool.migrate_refused(&python);
    assert!(
        message.contains(&err.to_string()),
        "python said {message:?}, rust {err}"
    );

    // ... and an edited migration.
    let mut conn = fresh.connect().await;
    conn.execute(AssertSqlSafe(format!(
        "UPDATE joseph_schema_migrations SET checksum = '{}' WHERE version = 1",
        "f".repeat(64)
    )))
    .await
    .unwrap();
    conn.close().await.unwrap();
    let err = fresh.migrate(catalog).await.unwrap_err();
    assert!(
        matches!(err, MigrationError::ChecksumMismatch { version: 1, .. }),
        "{err:?}"
    );
    let message = tool.migrate_refused(&fresh);
    assert!(
        message.contains(&err.to_string()),
        "python said {message:?}, rust {err}"
    );
    python.cleanup().await;
    fresh.cleanup().await;
}
