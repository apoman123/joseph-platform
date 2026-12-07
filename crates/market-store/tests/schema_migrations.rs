// SPDX-License-Identifier: MIT
//! Cross-runtime tests of the Market database's versioned migrations: the
//! Python Market service (through `tools/market_store_compat.py migrate`)
//! and this crate build, adopt and refuse databases alike, on SQLite and,
//! with `JOSEPH_TEST_POSTGRES_URL`, on PostgreSQL.
//!
//! The Python checks need `joseph-market-engine/.venv` or `uv`; without
//! them they are skipped unless `JOSEPH_REQUIRE_PYTHON_COMPAT=1`.

use std::path::{Path, PathBuf};

use joseph_market_store::{MIGRATIONS, SqlStore, StoreError};
use joseph_schema_migrations::MigrationError;
use joseph_schema_migrations::testing::{PythonTool, Scratch, Server, check_cross_runtime};
use sqlx::{AssertSqlSafe, Connection, Executor};

/// SQL dump of a database the Python adapters wrote.
const PYTHON_DUMP: &str = include_str!("../fixtures/python-market.sql");

/// Returns the repository root.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Returns the Python Market compatibility tool, if Python is available.
fn tool() -> Option<PythonTool> {
    PythonTool::find(
        &root(),
        "joseph-market-engine",
        "tools/market_store_compat.py",
    )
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

/// Checks that the store migrates a new database, records itself in the
/// ledger and refuses a newer one with the plain message.
#[tokio::test]
async fn the_store_migrates_and_guards_its_database() {
    for server in Server::all() {
        let scratch = Scratch::new(&server, "store").await;
        let store = SqlStore::connect(scratch.python_url()).await.unwrap();
        let outcome = store.migrate().await.unwrap();
        assert_eq!((outcome.from, outcome.to), (0, MIGRATIONS.latest()));
        let mut conn = scratch.connect().await;
        let (by,): (String,) =
            sqlx::query_as("SELECT applied_by FROM joseph_schema_migrations WHERE version = 1")
                .fetch_one(&mut conn)
                .await
                .unwrap();
        assert!(by.starts_with("rust joseph-market-store "), "{by}");
        conn.execute(AssertSqlSafe(format!(
            "INSERT INTO joseph_schema_migrations (component, version, name, checksum, kind, \
             applied_at_ms, applied_by) VALUES ('market', {}, 'future', 'x', 'applied', 1, 'x')",
            MIGRATIONS.latest() + 1
        )))
        .await
        .unwrap();
        conn.close().await.unwrap();
        let err = store.migrate().await.unwrap_err();
        assert!(
            matches!(err, StoreError::Schema(MigrationError::NewerSchema { .. })),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .starts_with("the market database is at schema version")
        );
        store.close().await;
        scratch.cleanup().await;
    }
}

/// Checks that both runtimes adopt the committed pre-versioning Python
/// database alike: stamped, Python tables kept, Rust tables added.
#[tokio::test(flavor = "multi_thread")]
async fn both_runtimes_adopt_the_committed_python_database() {
    let fresh = Scratch::new(&Server::Sqlite, "dump_fresh").await;
    fresh.migrate(&MIGRATIONS).await.unwrap();
    let expected = fresh.dump().await;
    fresh.cleanup().await;
    let rust = Scratch::new(&Server::Sqlite, "dump_rust").await;
    let python = Scratch::new(&Server::Sqlite, "dump_python").await;
    for scratch in [&rust, &python] {
        let mut conn = scratch.connect().await;
        conn.execute(sqlx::raw_sql(AssertSqlSafe(PYTHON_DUMP)))
            .await
            .unwrap();
        // The committed dump predates versioning; a regenerated one carries
        // a ledger, which is dropped to keep this an adoption test.
        conn.execute("DROP TABLE IF EXISTS joseph_schema_migrations")
            .await
            .unwrap();
        conn.close().await.unwrap();
    }
    let store = SqlStore::connect(rust.python_url()).await.unwrap();
    let outcome = store.migrate().await.unwrap();
    store.close().await;
    assert!(outcome.stamped);
    assert_eq!((outcome.from, outcome.to), (0, MIGRATIONS.latest()));
    assert_eq!(rust.dump().await, expected);
    assert_eq!(rust.ledger().await[0].4, "stamped");
    if let Some(tool) = tool() {
        let (from, to, stamped) = tool.migrate_ok(&python);
        assert_eq!(
            (from, to, stamped),
            (0, u64::from(MIGRATIONS.latest()), true)
        );
        assert_eq!(python.dump().await, expected);
        assert_eq!(python.ledger().await, rust.ledger().await);
    }
    rust.cleanup().await;
    python.cleanup().await;
}
