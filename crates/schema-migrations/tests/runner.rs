// SPDX-License-Identifier: MIT
//! Runner tests on a three-version catalog: the ladder from every version,
//! baseline adoption, the newer-schema, checksum, wrong-database and gap
//! guards, rollback of a failed migration and concurrent migrators.
//!
//! Every test runs on SQLite; with `JOSEPH_TEST_POSTGRES_URL` set it runs on
//! PostgreSQL too, each case in a temporary schema.

use std::sync::atomic::{AtomicU64, Ordering};

use joseph_schema_migrations::{
    Catalog, Dialect, Migration, MigrationError, Outcome, migrate, schema_dump,
};
use sqlx::any::install_default_drivers;
use sqlx::{AnyConnection, AssertSqlSafe, Connection, Executor, Row};

/// Baseline of the test catalog.
const V1: &str = "-- test baseline
CREATE TABLE IF NOT EXISTS items (
	id VARCHAR(16) NOT NULL,
	qty INTEGER NOT NULL,
	PRIMARY KEY (id)
);

CREATE INDEX IF NOT EXISTS ix_items_qty ON items (qty);

CREATE TABLE IF NOT EXISTS notes (
	body TEXT
);
";

/// Version 2 adds a column.
const V2: &str = "ALTER TABLE items ADD COLUMN label TEXT;\n";

/// Version 3 adds a table and fills the new column.
const V3: &str = "CREATE TABLE extras (
	id VARCHAR(16) NOT NULL
);

UPDATE items SET label = 'none' WHERE label IS NULL;
";

/// The test catalog's migrations.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "baseline",
        sqlite: V1,
        postgres: V1,
    },
    Migration {
        version: 2,
        name: "item_label",
        sqlite: V2,
        postgres: V2,
    },
    Migration {
        version: 3,
        name: "extras",
        sqlite: V3,
        postgres: V3,
    },
];

/// The test catalog.
const CATALOG: Catalog = Catalog {
    component: "test",
    migrations: MIGRATIONS,
};

/// Counter that keeps schema and file names unique.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A scratch database: an SQLite file or a PostgreSQL schema.
struct Scratch {
    /// SQLx URL of the database.
    url: String,
    /// Dialect of the database.
    dialect: Dialect,
    /// PostgreSQL admin URL and schema to drop, if any.
    postgres: Option<(String, String)>,
    /// SQLite file to remove, if any.
    file: Option<std::path::PathBuf>,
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
    /// Creates a fresh SQLite file database.
    fn sqlite() -> Self {
        let path = std::env::temp_dir().join(format!(
            "joseph-schema-migrations-{}-{}.db",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        Self {
            url: format!("sqlite:{SQLX_URL_SLASHES}{}?mode=rwc", path.display()),
            dialect: Dialect::Sqlite,
            postgres: None,
            file: Some(path),
        }
    }

    /// Creates a fresh schema on the configured PostgreSQL server, if any.
    async fn postgres() -> Option<Self> {
        let admin = std::env::var("JOSEPH_TEST_POSTGRES_URL").ok()?;
        let schema = format!(
            "joseph_migrations_test_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let mut conn = AnyConnection::connect(&admin).await.unwrap();
        conn.execute(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .await
            .unwrap();
        conn.close().await.unwrap();
        let separator = if admin.contains('?') { '&' } else { '?' };
        Some(Self {
            url: format!("{admin}{separator}options=-csearch_path%3D{schema}"),
            dialect: Dialect::Postgres,
            postgres: Some((admin, schema)),
            file: None,
        })
    }

    /// Opens a connection; SQLite waits up to 10 s for another writer.
    async fn connect(&self) -> AnyConnection {
        let mut conn = AnyConnection::connect(&self.url).await.unwrap();
        if self.dialect == Dialect::Sqlite {
            conn.execute("PRAGMA busy_timeout=10000").await.unwrap();
        }
        conn
    }

    /// Drops the schema or removes the file.
    async fn cleanup(self) {
        if let Some((admin, schema)) = &self.postgres {
            let mut conn = AnyConnection::connect(admin).await.unwrap();
            conn.execute(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
                .await
                .unwrap();
            conn.close().await.unwrap();
        }
        if let Some(path) = &self.file {
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
            }
        }
    }
}

/// Returns the scratch databases of one test: SQLite, plus PostgreSQL when
/// configured.
async fn scratches() -> Vec<Scratch> {
    install_default_drivers();
    let mut all = vec![Scratch::sqlite()];
    all.extend(Scratch::postgres().await);
    all
}

/// Migrates `conn` with `catalog` as the test runtime.
async fn run(
    conn: &mut AnyConnection,
    dialect: Dialect,
    catalog: &Catalog,
) -> Result<Outcome, MigrationError> {
    migrate(conn, dialect, catalog, "rust test", 1_000).await
}

/// Returns `(version, kind)` of every ledger row.
async fn ledger(conn: &mut AnyConnection) -> Vec<(i64, String)> {
    sqlx::query(
        "SELECT CAST(version AS BIGINT), kind FROM joseph_schema_migrations ORDER BY version",
    )
    .fetch_all(conn)
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

/// Returns the ids and labels of the stored items.
async fn items(conn: &mut AnyConnection) -> Vec<(String, Option<String>)> {
    sqlx::query("SELECT id, label FROM items ORDER BY id")
        .fetch_all(conn)
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
}

/// Checks that a new database reaches the newest version once.
#[tokio::test]
async fn creates_a_new_database_at_the_newest_version() {
    for db in scratches().await {
        let mut conn = db.connect().await;
        let first = run(&mut conn, db.dialect, &CATALOG).await.unwrap();
        assert_eq!(
            first,
            Outcome {
                from: 0,
                to: 3,
                stamped: false
            }
        );
        let again = run(&mut conn, db.dialect, &CATALOG).await.unwrap();
        assert_eq!((again.from, again.to), (3, 3));
        assert_eq!(
            ledger(&mut conn).await,
            [
                (1, "applied".to_owned()),
                (2, "applied".to_owned()),
                (3, "applied".to_owned())
            ]
        );
        conn.close().await.unwrap();
        db.cleanup().await;
    }
}

/// Checks that a database left at every older version upgrades, keeps its
/// rows and ends with the schema of a new database.
#[tokio::test]
async fn upgrades_from_every_version_and_keeps_data() {
    for db in scratches().await {
        // `db` is the reference: a new database at the newest version.
        let mut new = db.connect().await;
        run(&mut new, db.dialect, &CATALOG).await.unwrap();
        let expected = schema_dump(&mut new, db.dialect).await.unwrap();
        new.close().await.unwrap();
        for version in 0..=CATALOG.latest() {
            let step = match db.dialect {
                Dialect::Sqlite => Scratch::sqlite(),
                Dialect::Postgres => Scratch::postgres().await.unwrap(),
            };
            let mut conn = step.connect().await;
            if version > 0 {
                run(&mut conn, step.dialect, &CATALOG.up_to(version))
                    .await
                    .unwrap();
                conn.execute("INSERT INTO items (id, qty) VALUES ('kept', 7)")
                    .await
                    .unwrap();
            }
            let outcome = run(&mut conn, step.dialect, &CATALOG).await.unwrap();
            assert_eq!((outcome.from, outcome.to), (version, 3), "from {version}");
            assert_eq!(
                schema_dump(&mut conn, step.dialect).await.unwrap(),
                expected,
                "from {version}"
            );
            if version > 0 {
                // Version 3 fills the label of rows that existed before it.
                let label = (version < 3).then(|| "none".to_owned());
                assert_eq!(items(&mut conn).await, [("kept".to_owned(), label)]);
            }
            conn.close().await.unwrap();
            step.cleanup().await;
        }
        db.cleanup().await;
    }
}

/// Checks that an unversioned database with baseline tables is stamped,
/// keeps its rows and gains the missing tables.
#[tokio::test]
async fn adopts_an_unversioned_baseline_database() {
    for db in scratches().await {
        let mut conn = db.connect().await;
        conn.execute(
            "CREATE TABLE items (id VARCHAR(16) NOT NULL, qty INTEGER NOT NULL, \
             PRIMARY KEY (id))",
        )
        .await
        .unwrap();
        conn.execute("INSERT INTO items (id, qty) VALUES ('old', 1)")
            .await
            .unwrap();
        let outcome = run(&mut conn, db.dialect, &CATALOG).await.unwrap();
        assert_eq!(
            outcome,
            Outcome {
                from: 0,
                to: 3,
                stamped: true
            }
        );
        assert_eq!(ledger(&mut conn).await[0], (1, "stamped".to_owned()));
        assert_eq!(
            items(&mut conn).await,
            [("old".to_owned(), Some("none".to_owned()))]
        );
        let dump = schema_dump(&mut conn, db.dialect).await.unwrap();
        assert!(dump.contains("table notes"), "{dump}");
        assert!(dump.contains("ix_items_qty"), "{dump}");
        conn.close().await.unwrap();
        db.cleanup().await;
    }
}

/// Checks that an unversioned table with other columns is refused and
/// nothing is written.
#[tokio::test]
async fn refuses_an_unversioned_database_that_differs() {
    for db in scratches().await {
        let mut conn = db.connect().await;
        conn.execute("CREATE TABLE items (id VARCHAR(16) NOT NULL, weight INTEGER)")
            .await
            .unwrap();
        let err = run(&mut conn, db.dialect, &CATALOG).await.unwrap_err();
        match &err {
            MigrationError::NotBaseline {
                table,
                missing,
                unexpected,
                ..
            } => {
                assert_eq!(table, "items");
                assert_eq!(missing, &["qty"]);
                assert_eq!(unexpected, &["weight"]);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(err.to_string().contains("does not match the baseline"));
        let dump = schema_dump(&mut conn, db.dialect).await.unwrap();
        assert!(!dump.contains("notes"), "{dump}");
        conn.close().await.unwrap();
        db.cleanup().await;
    }
}

/// Checks that an older release refuses a database migrated by a newer one.
#[tokio::test]
async fn refuses_a_newer_database() {
    for db in scratches().await {
        let mut conn = db.connect().await;
        run(&mut conn, db.dialect, &CATALOG).await.unwrap();
        let err = run(&mut conn, db.dialect, &CATALOG.up_to(1))
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                MigrationError::NewerSchema {
                    found: 3,
                    supported: 1,
                    ..
                }
            ),
            "{err:?}"
        );
        assert!(err.to_string().contains(
            "the test database is at schema version 3, newer than version 1, the newest this \
             release knows"
        ));
        conn.close().await.unwrap();
        db.cleanup().await;
    }
}

/// Checks that an edited applied migration is refused.
#[tokio::test]
async fn refuses_an_edited_migration() {
    /// Version 2 as edited after it was applied.
    const EDITED: &[Migration] = &[
        MIGRATIONS[0],
        Migration {
            version: 2,
            name: "item_label",
            sqlite: "ALTER TABLE items ADD COLUMN label VARCHAR(8);\n",
            postgres: "ALTER TABLE items ADD COLUMN label VARCHAR(8);\n",
        },
    ];
    for db in scratches().await {
        let mut conn = db.connect().await;
        run(&mut conn, db.dialect, &CATALOG.up_to(2)).await.unwrap();
        let edited = Catalog {
            component: "test",
            migrations: EDITED,
        };
        let err = run(&mut conn, db.dialect, &edited).await.unwrap_err();
        assert!(
            matches!(err, MigrationError::ChecksumMismatch { version: 2, .. }),
            "{err:?}"
        );
        // The newer full catalog still refuses: the check runs before work.
        let mut bad = EDITED.to_vec();
        bad.push(MIGRATIONS[2]);
        let bad: &'static [Migration] = Box::leak(bad.into_boxed_slice());
        let err = run(
            &mut conn,
            db.dialect,
            &Catalog {
                component: "test",
                migrations: bad,
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, MigrationError::ChecksumMismatch { .. }));
        assert_eq!(ledger(&mut conn).await.len(), 2);
        conn.close().await.unwrap();
        db.cleanup().await;
    }
}

/// Checks the wrong-database and gap guards.
#[tokio::test]
async fn refuses_another_component_and_a_ledger_gap() {
    for db in scratches().await {
        let mut conn = db.connect().await;
        run(&mut conn, db.dialect, &CATALOG).await.unwrap();
        let other = Catalog {
            component: "other",
            migrations: MIGRATIONS,
        };
        let err = run(&mut conn, db.dialect, &other).await.unwrap_err();
        assert!(
            matches!(&err, MigrationError::WrongDatabase { found, .. } if found == "test"),
            "{err:?}"
        );
        conn.execute("DELETE FROM joseph_schema_migrations WHERE version = 2")
            .await
            .unwrap();
        let err = run(&mut conn, db.dialect, &CATALOG).await.unwrap_err();
        assert!(
            matches!(err, MigrationError::Gap { missing: 2, .. }),
            "{err:?}"
        );
        conn.close().await.unwrap();
        db.cleanup().await;
    }
}

/// Checks that a failing migration leaves no partial change behind.
#[tokio::test]
async fn rolls_back_a_failed_migration() {
    /// Version 2 whose second statement fails.
    const FAILING: &[Migration] = &[
        MIGRATIONS[0],
        Migration {
            version: 2,
            name: "broken",
            sqlite: "CREATE TABLE half (id TEXT);\nINSERT INTO missing_table VALUES (1);\n",
            postgres: "CREATE TABLE half (id TEXT);\nINSERT INTO missing_table VALUES (1);\n",
        },
    ];
    for db in scratches().await {
        let mut conn = db.connect().await;
        let catalog = Catalog {
            component: "test",
            migrations: FAILING,
        };
        let err = run(&mut conn, db.dialect, &catalog).await.unwrap_err();
        assert!(
            matches!(&err, MigrationError::Failed { version: 2, name, .. } if name == "broken"),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .starts_with("test migration 2 (broken) failed and was rolled back: "),
            "{err}"
        );
        assert_eq!(ledger(&mut conn).await, [(1, "applied".to_owned())]);
        let dump = schema_dump(&mut conn, db.dialect).await.unwrap();
        assert!(!dump.contains("table half"), "{dump}");
        conn.close().await.unwrap();
        db.cleanup().await;
    }
}

/// Checks that services starting together apply each migration once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_migrators_apply_each_version_once() {
    for db in scratches().await {
        let db = std::sync::Arc::new(db);
        let mut tasks = Vec::new();
        for _ in 0..6 {
            let db = std::sync::Arc::clone(&db);
            tasks.push(tokio::spawn(async move {
                let mut conn = db.connect().await;
                let outcome = run(&mut conn, db.dialect, &CATALOG).await.unwrap();
                conn.close().await.unwrap();
                outcome
            }));
        }
        let mut outcomes = Vec::new();
        for task in tasks {
            outcomes.push(task.await.unwrap());
        }
        assert!(outcomes.iter().all(|o| o.to == 3));
        let mut conn = db.connect().await;
        assert_eq!(ledger(&mut conn).await.len(), 3);
        conn.close().await.unwrap();
        let db = std::sync::Arc::into_inner(db).unwrap();
        db.cleanup().await;
    }
}
