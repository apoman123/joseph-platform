// SPDX-License-Identifier: MIT
//! A dialect-specific but runtime-neutral description of a schema, used to
//! prove that two databases have the same tables, columns, keys, indexes
//! and triggers.

use std::fmt::Write as _;

use sqlx::{AnyConnection, Row};

use crate::{Dialect, MigrationError};

/// Lists the tables of a SQLite database, internal ones excluded.
const SQLITE_TABLES: &str = "SELECT name FROM sqlite_master WHERE type = 'table' \
                             AND name NOT LIKE 'sqlite_%' ORDER BY name";
/// Describes the columns of SQLite table `$1`.
const SQLITE_COLUMNS: &str = "SELECT name, type, \"notnull\", dflt_value, pk \
                              FROM pragma_table_info($1) ORDER BY cid";
/// Lists the indexes of SQLite table `$1`.
const SQLITE_INDEXES: &str = "SELECT name, \"unique\", origin FROM pragma_index_list($1) \
                              ORDER BY name";
/// Lists the columns of SQLite index `$1`.
const SQLITE_INDEX_COLUMNS: &str = "SELECT name FROM pragma_index_info($1) ORDER BY seqno";
/// Lists the triggers of a SQLite database.
const SQLITE_TRIGGERS: &str = "SELECT name, tbl_name, sql FROM sqlite_master \
                               WHERE type = 'trigger' ORDER BY name";

/// Returns the current PostgreSQL schema.
const POSTGRES_SCHEMA: &str = "SELECT CAST(current_schema() AS TEXT)";
/// Lists the tables of the current PostgreSQL schema.
const POSTGRES_TABLES: &str = "SELECT CAST(table_name AS TEXT) FROM information_schema.tables \
                               WHERE table_schema = current_schema() \
                               AND table_type = 'BASE TABLE' ORDER BY table_name";
/// Describes the columns of PostgreSQL table `$1`.
const POSTGRES_COLUMNS: &str = "SELECT CAST(column_name AS TEXT), CAST(data_type AS TEXT), \
                                CAST(character_maximum_length AS BIGINT), \
                                CAST(is_nullable AS TEXT), CAST(column_default AS TEXT) \
                                FROM information_schema.columns \
                                WHERE table_schema = current_schema() AND table_name = $1 \
                                ORDER BY ordinal_position";
/// Lists the constraints of PostgreSQL table `$1`.
const POSTGRES_CONSTRAINTS: &str = "SELECT CAST(c.conname AS TEXT), \
                                    CAST(pg_get_constraintdef(c.oid) AS TEXT) \
                                    FROM pg_constraint c JOIN pg_class t ON t.oid = c.conrelid \
                                    JOIN pg_namespace n ON n.oid = t.relnamespace \
                                    WHERE n.nspname = current_schema() AND t.relname = $1 \
                                    ORDER BY c.conname";
/// Lists the indexes of PostgreSQL table `$1`.
const POSTGRES_INDEXES: &str = "SELECT CAST(indexname AS TEXT), CAST(indexdef AS TEXT) \
                                FROM pg_indexes WHERE schemaname = current_schema() \
                                AND tablename = $1 ORDER BY indexname";
/// Lists the user triggers of the current PostgreSQL schema.
const POSTGRES_TRIGGERS: &str = "SELECT CAST(g.tgname AS TEXT), \
                                 CAST(pg_get_triggerdef(g.oid) AS TEXT) \
                                 FROM pg_trigger g JOIN pg_class t ON t.oid = g.tgrelid \
                                 JOIN pg_namespace n ON n.oid = t.relnamespace \
                                 WHERE n.nspname = current_schema() AND NOT g.tgisinternal \
                                 ORDER BY t.relname, g.tgname";
/// Lists the functions of the current PostgreSQL schema.
const POSTGRES_FUNCTIONS: &str = "SELECT CAST(p.proname AS TEXT), CAST(p.prosrc AS TEXT) \
                                  FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                                  WHERE n.nspname = current_schema() ORDER BY p.proname";

/// Describes the schema of the database on `conn`: every table with its
/// columns (type, nullability, default, key), constraints and indexes,
/// then triggers and (PostgreSQL) functions, one item per line.
///
/// Two databases of the same dialect built from the same migrations give
/// the same text whichever runtime migrated them, and a PostgreSQL schema
/// name never appears in it.
///
/// # Errors
///
/// [`MigrationError::Database`] when a catalog query fails.
pub async fn schema_dump(
    conn: &mut AnyConnection,
    dialect: Dialect,
) -> Result<String, MigrationError> {
    match dialect {
        Dialect::Sqlite => sqlite_dump(conn).await,
        Dialect::Postgres => postgres_dump(conn).await,
    }
}

/// Returns column `index` of every row of `sql` bound to `arg` as text.
async fn strings(
    conn: &mut AnyConnection,
    sql: &'static str,
    arg: &str,
) -> Result<Vec<String>, MigrationError> {
    let rows = sqlx::query(sql)
        .bind(arg.to_owned())
        .fetch_all(&mut *conn)
        .await?;
    rows.iter()
        .map(|row| row.try_get::<String, _>(0).map_err(MigrationError::from))
        .collect()
}

/// Collapses runs of whitespace in `sql` to one space.
fn squeeze(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Describes a SQLite schema.
async fn sqlite_dump(conn: &mut AnyConnection) -> Result<String, MigrationError> {
    let mut out = String::new();
    let tables: Vec<String> = sqlx::query(SQLITE_TABLES)
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, _>>()?;
    for table in tables {
        let _ = writeln!(out, "table {table}");
        let columns = sqlx::query(SQLITE_COLUMNS)
            .bind(table.clone())
            .fetch_all(&mut *conn)
            .await?;
        for row in &columns {
            let name: String = row.try_get(0)?;
            let kind: String = row.try_get(1)?;
            let not_null: i64 = row.try_get(2)?;
            let default: Option<String> = row.try_get(3)?;
            let key: i64 = row.try_get(4)?;
            let _ = writeln!(
                out,
                "  column {name} {kind} not_null={not_null} default={default:?} key={key}"
            );
        }
        let indexes = sqlx::query(SQLITE_INDEXES)
            .bind(table.clone())
            .fetch_all(&mut *conn)
            .await?;
        for row in &indexes {
            let name: String = row.try_get(0)?;
            let unique: i64 = row.try_get(1)?;
            let origin: String = row.try_get(2)?;
            let columns = strings(conn, SQLITE_INDEX_COLUMNS, &name).await?;
            let _ = writeln!(
                out,
                "  index {name} unique={unique} origin={origin} ({})",
                columns.join(", ")
            );
        }
    }
    let triggers = sqlx::query(SQLITE_TRIGGERS).fetch_all(&mut *conn).await?;
    for row in &triggers {
        let name: String = row.try_get(0)?;
        let table: String = row.try_get(1)?;
        let sql: String = row.try_get(2)?;
        let _ = writeln!(out, "trigger {name} on {table}: {}", squeeze(&sql));
    }
    Ok(out)
}

/// Describes the current PostgreSQL schema without its name.
async fn postgres_dump(conn: &mut AnyConnection) -> Result<String, MigrationError> {
    let schema: String = sqlx::query(POSTGRES_SCHEMA)
        .fetch_one(&mut *conn)
        .await?
        .try_get(0)?;
    let unqualify = |text: &str| text.replace(&format!("{schema}."), "");
    let mut out = String::new();
    let tables: Vec<String> = sqlx::query(POSTGRES_TABLES)
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, _>>()?;
    for table in tables {
        let _ = writeln!(out, "table {table}");
        let columns = sqlx::query(POSTGRES_COLUMNS)
            .bind(table.clone())
            .fetch_all(&mut *conn)
            .await?;
        for row in &columns {
            let name: String = row.try_get(0)?;
            let kind: String = row.try_get(1)?;
            let length: Option<i64> = row.try_get(2)?;
            let nullable: String = row.try_get(3)?;
            let default: Option<String> = row.try_get(4)?;
            let default = default.map(|text| unqualify(&text));
            let _ = writeln!(
                out,
                "  column {name} {kind} length={length:?} nullable={nullable} default={default:?}"
            );
        }
        for kind in [POSTGRES_CONSTRAINTS, POSTGRES_INDEXES] {
            let rows = sqlx::query(kind)
                .bind(table.clone())
                .fetch_all(&mut *conn)
                .await?;
            let label = if kind == POSTGRES_CONSTRAINTS {
                "constraint"
            } else {
                "index"
            };
            for row in &rows {
                let name: String = row.try_get(0)?;
                let definition: String = row.try_get(1)?;
                let _ = writeln!(out, "  {label} {name}: {}", unqualify(&definition));
            }
        }
    }
    for (label, sql) in [
        ("trigger", POSTGRES_TRIGGERS),
        ("function", POSTGRES_FUNCTIONS),
    ] {
        let rows = sqlx::query(sql).fetch_all(&mut *conn).await?;
        for row in &rows {
            let name: String = row.try_get(0)?;
            let definition: String = row.try_get(1)?;
            let _ = writeln!(out, "{label} {name}: {}", squeeze(&unqualify(&definition)));
        }
    }
    Ok(out)
}
