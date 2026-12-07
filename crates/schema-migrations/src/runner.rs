// SPDX-License-Identifier: MIT
//! The migration runner: ledger checks, baseline adoption and one locked
//! transaction per migration.

use std::collections::BTreeSet;

use sqlx::{Any, AnyConnection, AssertSqlSafe, Connection, Executor, Row, Transaction};

use crate::{Catalog, Dialect, LEDGER_TABLE, MigrationError, baseline_tables, checksum};

/// DDL of the ledger, shared word for word with the Python services.
pub(crate) const LEDGER_DDL: &str = "CREATE TABLE IF NOT EXISTS joseph_schema_migrations (
	component VARCHAR(32) NOT NULL,
	version INTEGER NOT NULL,
	name VARCHAR(128) NOT NULL,
	checksum VARCHAR(64) NOT NULL,
	kind VARCHAR(16) NOT NULL,
	applied_at_ms BIGINT NOT NULL,
	applied_by VARCHAR(160) NOT NULL,
	PRIMARY KEY (component, version)
)";

/// Takes the transaction-scoped PostgreSQL migration lock of the current
/// schema; answers one row once the lock is held.
const LOCK_SQL: &str = "SELECT count(*) FROM (SELECT pg_advisory_xact_lock(1246712653, \
                        hashtext(coalesce(current_schema(), '')))) AS taken";

/// Reads the ledger in version order.
const LEDGER_SQL: &str = "SELECT component, CAST(version AS BIGINT), name, checksum \
                          FROM joseph_schema_migrations ORDER BY component, version";

/// Records one applied or stamped migration.
const INSERT_SQL: &str = "INSERT INTO joseph_schema_migrations \
                          (component, version, name, checksum, kind, applied_at_ms, applied_by) \
                          VALUES ($1, $2, $3, $4, $5, $6, $7)";

/// Lists the tables of a SQLite database.
const SQLITE_TABLES_SQL: &str = "SELECT name FROM sqlite_master WHERE type = 'table'";

/// Lists the tables of the current PostgreSQL schema.
const POSTGRES_TABLES_SQL: &str = "SELECT CAST(table_name AS TEXT) FROM information_schema.tables \
                                   WHERE table_schema = current_schema() \
                                   AND table_type = 'BASE TABLE'";

/// Lists the columns of SQLite table `$1`.
const SQLITE_COLUMNS_SQL: &str = "SELECT name FROM pragma_table_info($1) ORDER BY cid";

/// Lists the columns of PostgreSQL table `$1` in the current schema.
const POSTGRES_COLUMNS_SQL: &str = "SELECT CAST(column_name AS TEXT) \
                                    FROM information_schema.columns \
                                    WHERE table_schema = current_schema() \
                                    AND table_name = $1 ORDER BY ordinal_position";

/// What [`migrate`] did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Outcome {
    /// Version before the run (0 for a database without a ledger).
    pub from: u32,
    /// Version after the run.
    pub to: u32,
    /// True when an existing unversioned database was adopted as the
    /// baseline instead of created.
    pub stamped: bool,
}

/// One ledger row.
#[derive(Debug)]
struct LedgerRow {
    /// Database the row belongs to.
    component: String,
    /// Applied version.
    version: u32,
    /// Migration name.
    name: String,
    /// Checksum of the applied file.
    checksum: String,
}

/// Brings the database on `conn` to the newest version of `catalog`.
///
/// Without work to do it only reads and checks the ledger. Otherwise each
/// pending migration runs in its own transaction that takes the migration
/// lock, re-reads the ledger, applies the statements and records the
/// version as applied by `applied_by` at `now_ms`. A database without a
/// ledger that already holds baseline tables is adopted: the baseline's
/// `IF NOT EXISTS` statements add what is missing and version 1 is
/// recorded as `stamped`.
///
/// # Errors
///
/// [`MigrationError::NewerSchema`], [`MigrationError::ChecksumMismatch`],
/// [`MigrationError::NotBaseline`], [`MigrationError::WrongDatabase`] or
/// [`MigrationError::Gap`] when the database cannot be migrated safely,
/// with nothing changed; [`MigrationError::Failed`] when a statement of a
/// migration fails, with that migration rolled back;
/// [`MigrationError::Database`] when the connection or ledger fails.
pub async fn migrate(
    conn: &mut AnyConnection,
    dialect: Dialect,
    catalog: &Catalog,
    applied_by: &str,
    now_ms: i64,
) -> Result<Outcome, MigrationError> {
    catalog.validate()?;
    let latest = catalog.latest();
    if table_names(conn, dialect).await?.contains(LEDGER_TABLE) {
        let current = check(&ledger(conn).await?, dialect, catalog)?;
        if current == latest {
            return Ok(Outcome {
                from: current,
                to: current,
                stamped: false,
            });
        }
    }
    let mut from = None;
    let mut stamped = false;
    loop {
        let mut tx = begin_locked(conn, dialect).await?;
        tx.execute(LEDGER_DDL).await?;
        let current = check(&ledger(&mut tx).await?, dialect, catalog)?;
        let from = *from.get_or_insert(current);
        let Some(next) = catalog.get(current + 1) else {
            tx.commit().await?;
            return Ok(Outcome {
                from,
                to: current,
                stamped,
            });
        };
        let kind = if current == 0 && adopt(&mut tx, dialect, catalog).await? {
            stamped = true;
            "stamped"
        } else {
            "applied"
        };
        let sql = next.sql(dialect);
        for statement in crate::split_statements(sql).map_err(MigrationError::Invalid)? {
            if let Err(err) = tx.execute(AssertSqlSafe(statement)).await {
                let message = match MigrationError::from(err) {
                    MigrationError::Database(message) => message,
                    other => other.to_string(),
                };
                return Err(MigrationError::Failed {
                    component: catalog.component.to_owned(),
                    version: next.version,
                    name: next.name.to_owned(),
                    message,
                });
            }
        }
        sqlx::query(INSERT_SQL)
            .bind(catalog.component)
            .bind(i64::from(next.version))
            .bind(next.name)
            .bind(checksum(sql))
            .bind(kind)
            .bind(now_ms)
            .bind(applied_by.to_owned())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
}

/// Starts a transaction on `conn` that holds the migration lock of
/// `dialect`.
async fn begin_locked(
    conn: &mut AnyConnection,
    dialect: Dialect,
) -> Result<Transaction<'_, Any>, MigrationError> {
    match dialect {
        // IMMEDIATE takes SQLite's single write lock at once, so another
        // migrator waits (busy timeout) before it reads the ledger.
        Dialect::Sqlite => Ok(conn.begin_with("BEGIN IMMEDIATE").await?),
        Dialect::Postgres => {
            let mut tx = conn.begin().await?;
            sqlx::query(LOCK_SQL).fetch_one(&mut *tx).await?;
            Ok(tx)
        }
    }
}

/// Reads every ledger row on `conn`.
async fn ledger(conn: &mut AnyConnection) -> Result<Vec<LedgerRow>, MigrationError> {
    let rows = sqlx::query(LEDGER_SQL).fetch_all(&mut *conn).await?;
    rows.iter()
        .map(|row| {
            let version: i64 = row.try_get(1)?;
            Ok(LedgerRow {
                component: row.try_get(0)?,
                version: u32::try_from(version).map_err(|_| {
                    MigrationError::Invalid(format!("ledger version {version} is out of range"))
                })?,
                name: row.try_get(2)?,
                checksum: row.try_get(3)?,
            })
        })
        .collect()
}

/// Checks the ledger `rows` against `catalog` for `dialect`. Returns the
/// current version (0 for an empty ledger).
fn check(rows: &[LedgerRow], dialect: Dialect, catalog: &Catalog) -> Result<u32, MigrationError> {
    let component = catalog.component.to_owned();
    if let Some(other) = rows.iter().find(|row| row.component != catalog.component) {
        return Err(MigrationError::WrongDatabase {
            component,
            found: other.component.clone(),
        });
    }
    let mut current = 0;
    for row in rows {
        if row.version != current + 1 {
            return Err(MigrationError::Gap {
                component,
                missing: current + 1,
            });
        }
        current = row.version;
    }
    let supported = catalog.latest();
    if current > supported {
        return Err(MigrationError::NewerSchema {
            component,
            found: current,
            supported,
        });
    }
    for row in rows {
        let Some(migration) = catalog.get(row.version) else {
            continue;
        };
        let expected = checksum(migration.sql(dialect));
        if row.checksum != expected {
            return Err(MigrationError::ChecksumMismatch {
                component,
                version: row.version,
                name: row.name.clone(),
                stored: row.checksum.clone(),
                expected,
            });
        }
    }
    Ok(current)
}

/// Returns the table names of the database on `conn`.
async fn table_names(
    conn: &mut AnyConnection,
    dialect: Dialect,
) -> Result<BTreeSet<String>, MigrationError> {
    let sql = match dialect {
        Dialect::Sqlite => SQLITE_TABLES_SQL,
        Dialect::Postgres => POSTGRES_TABLES_SQL,
    };
    let rows = sqlx::query(sql).fetch_all(&mut *conn).await?;
    rows.iter()
        .map(|row| row.try_get::<String, _>(0).map_err(MigrationError::from))
        .collect()
}

/// Returns the column names of `table`, in table order.
async fn column_names(
    conn: &mut AnyConnection,
    dialect: Dialect,
    table: &str,
) -> Result<Vec<String>, MigrationError> {
    let sql = match dialect {
        Dialect::Sqlite => SQLITE_COLUMNS_SQL,
        Dialect::Postgres => POSTGRES_COLUMNS_SQL,
    };
    let rows = sqlx::query(sql)
        .bind(table.to_owned())
        .fetch_all(&mut *conn)
        .await?;
    rows.iter()
        .map(|row| row.try_get::<String, _>(0).map_err(MigrationError::from))
        .collect()
}

/// Checks whether the unversioned database on `conn` already holds
/// baseline tables of `catalog`, each with exactly the baseline's columns.
/// Returns false for a database without any of them.
async fn adopt(
    conn: &mut AnyConnection,
    dialect: Dialect,
    catalog: &Catalog,
) -> Result<bool, MigrationError> {
    let baseline = catalog
        .get(1)
        .ok_or_else(|| MigrationError::Invalid("the catalog has no baseline".to_owned()))?;
    let expected = baseline_tables(baseline.sql(dialect)).map_err(MigrationError::Invalid)?;
    let present = table_names(conn, dialect).await?;
    let mut adopted = false;
    for (table, columns) in expected {
        if !present.contains(&table) {
            continue;
        }
        adopted = true;
        let found = column_names(conn, dialect, &table).await?;
        let missing: Vec<String> = columns
            .iter()
            .filter(|c| !found.contains(c))
            .cloned()
            .collect();
        let unexpected: Vec<String> = found
            .iter()
            .filter(|c| !columns.contains(c))
            .cloned()
            .collect();
        if !missing.is_empty() || !unexpected.is_empty() {
            return Err(MigrationError::NotBaseline {
                component: catalog.component.to_owned(),
                table,
                missing,
                unexpected,
            });
        }
    }
    Ok(adopted)
}
