// SPDX-License-Identifier: MIT
//! Cross-runtime tests of the Execution database's versioned migrations:
//! the Python Execution service (through `tools/execution_store_compat.py
//! migrate`) and this crate build, adopt and refuse databases alike, and the
//! migrated audit table stays append-only, on SQLite and, with
//! `JOSEPH_TEST_POSTGRES_URL`, on PostgreSQL.
//!
//! The Python checks need `joseph-execution-engine/.venv` or `uv`; without
//! them they are skipped unless `JOSEPH_REQUIRE_PYTHON_COMPAT=1`.

#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::sync::Arc;

use joseph_execution_core::memory::ManualClock;
use joseph_execution_engine::storage::{MIGRATIONS, SqlStore, StorageError};
use joseph_schema_migrations::MigrationError;
use joseph_schema_migrations::testing::{PythonTool, Scratch, Server, check_cross_runtime};
use sqlx::{AnyConnection, AssertSqlSafe, Connection, Executor};

/// Returns the repository root.
#[cfg(unix)]
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Returns the Python Execution compatibility tool, if Python is available.
#[cfg(unix)]
fn tool() -> Option<PythonTool> {
    PythonTool::find(
        &root(),
        "joseph-execution-engine",
        "tools/execution_store_compat.py",
    )
}

/// Returns None on every platform without the Python Execution service's
/// `fcntl` database lock: its cross-runtime checks only run on Unix.
#[cfg(not(unix))]
fn tool() -> Option<PythonTool> {
    eprintln!("skipping cross-runtime migration checks: the Python Execution service needs fcntl");
    None
}

/// Migrates the database at `url` with the Rust store.
async fn store_migrate(
    url: &str,
) -> Result<joseph_execution_engine::storage::MigrationOutcome, StorageError> {
    let url = url.to_owned();
    tokio::task::spawn_blocking(move || {
        let store = SqlStore::connect(&url, Arc::new(ManualClock::new(1_000)))?;
        let outcome = store.migrate();
        store.close();
        outcome
    })
    .await
    .unwrap()
}

/// Inserts one audit row on `conn` and checks that changing or deleting it
/// fails.
async fn assert_append_only(conn: &mut AnyConnection) {
    conn.execute(
        "INSERT INTO audit_events (event_id, tenant_id, account_id, actor, action, \
         entity_type, entity_id, trace_id, ts_ms, payload, prev_hash, hash) VALUES \
         ('e1', 't', NULL, 'a', 'x', 'y', 'z', 'tr', 1, '{}', 'p', 'h')",
    )
    .await
    .unwrap();
    for statement in [
        "UPDATE audit_events SET actor = 'b'",
        "DELETE FROM audit_events",
    ] {
        let err = conn.execute(statement).await.unwrap_err();
        assert!(
            err.to_string().contains("audit log is append-only"),
            "{statement}: {err}"
        );
    }
}

/// Runs the ladder, equality, adoption and refusal checks against Python.
#[tokio::test(flavor = "multi_thread")]
async fn python_and_rust_migrate_alike() {
    let Some(tool) = tool() else {
        return;
    };
    for server in Server::all() {
        check_cross_runtime(&MIGRATIONS, &tool, &server).await;
    }
}

/// Checks that a database migrated by either runtime keeps the audit table
/// append-only, and that the store records itself and guards the schema.
#[tokio::test(flavor = "multi_thread")]
async fn migrated_audit_tables_stay_append_only() {
    let tool = tool();
    for server in Server::all() {
        let rust = Scratch::new(&server, "audit_rust").await;
        let outcome = store_migrate(rust.python_url()).await.unwrap();
        assert_eq!((outcome.from, outcome.to), (0, MIGRATIONS.latest()));
        let mut conn = rust.connect().await;
        assert_append_only(&mut conn).await;
        let (by,): (String,) =
            sqlx::query_as("SELECT applied_by FROM joseph_schema_migrations WHERE version = 1")
                .fetch_one(&mut conn)
                .await
                .unwrap();
        assert!(by.starts_with("rust joseph-execution-engine "), "{by}");
        if server.dialect() == joseph_schema_migrations::Dialect::Postgres {
            let err = conn.execute("TRUNCATE audit_events").await.unwrap_err();
            assert!(err.to_string().contains("audit log is append-only"));
        }
        conn.execute(AssertSqlSafe(format!(
            "INSERT INTO joseph_schema_migrations (component, version, name, checksum, kind, \
             applied_at_ms, applied_by) VALUES ('execution', {}, 'future', 'x', 'applied', 1, \
             'x')",
            MIGRATIONS.latest() + 1
        )))
        .await
        .unwrap();
        conn.close().await.unwrap();
        let err = store_migrate(rust.python_url()).await.unwrap_err();
        assert!(
            matches!(
                err,
                StorageError::Schema(MigrationError::NewerSchema { .. })
            ),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .starts_with("the execution database is at schema version")
        );
        rust.cleanup().await;
        if let Some(tool) = &tool {
            let python = Scratch::new(&server, "audit_python").await;
            tool.migrate_ok(&python);
            let mut conn = python.connect().await;
            assert_append_only(&mut conn).await;
            conn.close().await.unwrap();
            python.cleanup().await;
        }
    }
}

/// Checks that the Execution service refuses a Market database by its
/// ledger.
#[tokio::test(flavor = "multi_thread")]
async fn refuses_a_market_database() {
    let scratch = Scratch::new(&Server::Sqlite, "wrong").await;
    scratch
        .execute(
            "CREATE TABLE IF NOT EXISTS joseph_schema_migrations (
	component VARCHAR(32) NOT NULL,
	version INTEGER NOT NULL,
	name VARCHAR(128) NOT NULL,
	checksum VARCHAR(64) NOT NULL,
	kind VARCHAR(16) NOT NULL,
	applied_at_ms BIGINT NOT NULL,
	applied_by VARCHAR(160) NOT NULL,
	PRIMARY KEY (component, version)
);
INSERT INTO joseph_schema_migrations VALUES ('market', 1, 'baseline', 'x', 'applied', 1, 'x');
",
        )
        .await;
    let err = store_migrate(scratch.python_url()).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "this database holds the market schema, not the execution schema; check the database URL"
    );
    scratch.cleanup().await;
}
