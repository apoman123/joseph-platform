// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Throwaway PostgreSQL schemas for the engines of a stack
//! (`JOSEPH_SYSTEM_POSTGRES_URL`).
//!
//! Every engine instance gets its own new schema, as it would get its own
//! SQLite file, through `options=-c search_path=<schema>` in a
//! `postgresql+psycopg://` URL that the Python engines (SQLAlchemy) and the
//! Rust engines (`postgresql+driver` accepted) both read. The schemas are
//! dropped when the stack stops.

use std::sync::{Mutex, PoisonError};

use sqlx::{AssertSqlSafe, Connection, Executor, PgConnection};

use crate::error::HarnessError;

/// PostgreSQL driver the Python engines need (`uv run --with`).
pub const PYTHON_DRIVER: &str = "psycopg[binary]>=3.2,<4";

/// Schemas created on one server.
#[derive(Debug)]
pub struct Schemas {
    /// Server URL (`postgres://...`).
    server: String,
    /// Schemas created so far.
    created: Mutex<Vec<String>>,
}

/// Runs `statement` on `server`.
fn run(server: &str, statement: String) -> Result<(), HarnessError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| HarnessError::io("starting a PostgreSQL client runtime", err))?;
    runtime
        .block_on(async {
            let mut conn = PgConnection::connect(server).await?;
            conn.execute(AssertSqlSafe(statement)).await?;
            conn.close().await
        })
        .map_err(|err| HarnessError::Config(format!("PostgreSQL: {err}")))
}

/// Returns the system-test schemas on `server` whose harness process is
/// gone (a test binary holds its stack in a `static` and never drops it).
fn orphaned(server: &str) -> Vec<String> {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return Vec::new();
    };
    let names: Vec<String> = runtime
        .block_on(async {
            let mut conn = PgConnection::connect(server).await?;
            let names = sqlx::query_scalar::<_, String>(
                "SELECT nspname::text FROM pg_namespace WHERE nspname LIKE 'joseph\\_system\\_%'",
            )
            .fetch_all(&mut conn)
            .await?;
            conn.close().await?;
            Ok::<_, sqlx::Error>(names)
        })
        .unwrap_or_default();
    names
        .into_iter()
        .filter(|name| {
            name.split('_')
                .nth(2)
                .and_then(|pid| pid.parse::<u32>().ok())
                .is_some_and(|pid| {
                    pid != std::process::id()
                        && !std::path::Path::new(&format!("/proc/{pid}")).exists()
                })
        })
        .collect()
}

impl Schemas {
    /// Returns a schema factory on `server`, after dropping the schemas
    /// of earlier harness processes that are gone.
    pub fn new(server: &str) -> Self {
        let schemas = Self {
            server: server.to_owned(),
            created: Mutex::new(orphaned(server)),
        };
        schemas.drop_all();
        schemas
    }

    /// Creates the empty schema of engine `instance` and returns the
    /// database URL scoped to it.
    ///
    /// # Errors
    ///
    /// Returns [`HarnessError::Config`] when the server refuses.
    pub fn create(&self, instance: &str) -> Result<String, HarnessError> {
        let suffix: String = instance
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect();
        let schema = format!("joseph_system_{}_{suffix}", std::process::id());
        run(
            &self.server,
            format!("DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema}"),
        )?;
        self.created
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(schema.clone());
        Ok(scoped_url(&self.server, &schema))
    }

    /// Drops every schema created so far (best effort).
    pub fn drop_all(&self) {
        let schemas: Vec<String> = self
            .created
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect();
        for schema in schemas {
            if let Err(err) = run(
                &self.server,
                format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
            ) {
                eprintln!("could not drop schema {schema}: {err}");
            }
        }
    }
}

/// Returns the SQLAlchemy URL of `schema` on `server`.
pub fn scoped_url(server: &str, schema: &str) -> String {
    let rest = server
        .strip_prefix("postgres://")
        .or_else(|| server.strip_prefix("postgresql://"))
        .unwrap_or(server);
    let separator = if rest.contains('?') { '&' } else { '?' };
    format!("postgresql+psycopg://{rest}{separator}options=-c%20search_path%3D{schema}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the driver scheme and the search path option.
    #[test]
    fn scopes_urls_to_a_schema() {
        assert_eq!(
            scoped_url("postgres://u:p@h:5432/db", "s1"),
            "postgresql+psycopg://u:p@h:5432/db?options=-c%20search_path%3Ds1"
        );
        assert_eq!(
            scoped_url("postgresql://h/db?sslmode=disable", "s2"),
            "postgresql+psycopg://h/db?sslmode=disable&options=-c%20search_path%3Ds2"
        );
    }
}
