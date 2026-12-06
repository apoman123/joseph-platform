// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Tenant-scoped JSON body tables of the scripts API, shared with the
//! Python service: `strategy_activations` (`scripts/activations.py`) and
//! `python_script_jobs` (`scripts/jobs.py`).
//!
//! Each row keeps a contract body as JSON text plus one filter column
//! (`state` or `kind`). Updates are compare-and-swap on the exact stored
//! text, as in Python, so a background pass never overwrites a change made
//! meanwhile by either service.

use crate::{SqlStore, StoreError, StoreFuture};
use sqlx::{AssertSqlSafe, Row};

/// One of the body tables.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BodyTable {
    /// `strategy_activations(tenant_id, activation_id, state, body_json)`.
    Activations,
    /// `python_script_jobs(tenant_id, job_id, kind, body_json)`.
    ScriptJobs,
}

impl BodyTable {
    /// Returns the table, id column and filter column names.
    const fn names(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Activations => ("strategy_activations", "activation_id", "state"),
            Self::ScriptJobs => ("python_script_jobs", "job_id", "kind"),
        }
    }
}

/// One stored row: owner, id, filter column and the exact body text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BodyRow {
    /// Owning tenant.
    pub tenant_id: String,
    /// Row id.
    pub id: String,
    /// `state` of an activation or `kind` of a job.
    pub tag: String,
    /// Stored JSON text.
    pub body: String,
}

/// Port of the scripts API's body tables.
pub trait BodyStore: Send + Sync {
    /// Inserts `row` into `table`; returns false when the id exists.
    fn insert_body<'a>(&'a self, table: BodyTable, row: &'a BodyRow) -> StoreFuture<'a, bool>;

    /// Returns row `id` of `tenant_id`.
    fn body<'a>(
        &'a self,
        table: BodyTable,
        tenant_id: &'a str,
        id: &'a str,
    ) -> StoreFuture<'a, Option<BodyRow>>;

    /// Lists the rows of `tenant_id`, or of every tenant when None, whose
    /// filter column is `tag` when given.
    fn bodies<'a>(
        &'a self,
        table: BodyTable,
        tenant_id: Option<&'a str>,
        tag: Option<&'a str>,
    ) -> StoreFuture<'a, Vec<BodyRow>>;

    /// Replaces row `row.id` of `row.tenant_id` with `row` only when its
    /// body is still `previous`; returns whether it was replaced.
    fn replace_body<'a>(
        &'a self,
        table: BodyTable,
        row: &'a BodyRow,
        previous: &'a str,
    ) -> StoreFuture<'a, bool>;

    /// Deletes row `id` of `tenant_id`; returns whether it existed.
    fn delete_body<'a>(
        &'a self,
        table: BodyTable,
        tenant_id: &'a str,
        id: &'a str,
    ) -> StoreFuture<'a, bool>;
}

/// Decodes a body row selected as `tenant_id, id, tag, body_json`.
fn decode(row: &sqlx::any::AnyRow) -> Result<BodyRow, StoreError> {
    Ok(BodyRow {
        tenant_id: row.try_get(0)?,
        id: row.try_get(1)?,
        tag: row.try_get(2)?,
        body: row.try_get(3)?,
    })
}

impl SqlStore {
    /// See [`BodyStore::insert_body`].
    async fn insert_row(&self, table: BodyTable, row: &BodyRow) -> Result<bool, StoreError> {
        let (name, id, tag) = table.names();
        let result = sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO {name} (tenant_id, {id}, {tag}, body_json) VALUES ($1, $2, $3, $4) \
             ON CONFLICT DO NOTHING"
        )))
        .bind(row.tenant_id.as_str())
        .bind(row.id.as_str())
        .bind(row.tag.as_str())
        .bind(row.body.as_str())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// See [`BodyStore::body`].
    async fn select_row(
        &self,
        table: BodyTable,
        tenant_id: &str,
        row_id: &str,
    ) -> Result<Option<BodyRow>, StoreError> {
        let (name, id, tag) = table.names();
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT tenant_id, {id}, {tag}, body_json FROM {name} WHERE tenant_id = $1 AND {id} = $2"
        )))
        .bind(tenant_id)
        .bind(row_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(decode).transpose()
    }

    /// See [`BodyStore::bodies`].
    async fn select_rows(
        &self,
        table: BodyTable,
        tenant_id: Option<&str>,
        wanted: Option<&str>,
    ) -> Result<Vec<BodyRow>, StoreError> {
        let (name, id, tag) = table.names();
        let mut conditions = Vec::new();
        let mut binds = Vec::new();
        if let Some(tenant) = tenant_id {
            binds.push(tenant);
            conditions.push(format!("tenant_id = ${}", binds.len()));
        }
        if let Some(wanted) = wanted {
            binds.push(wanted);
            conditions.push(format!("{tag} = ${}", binds.len()));
        }
        let filter = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT tenant_id, {id}, {tag}, body_json FROM {name}{filter} ORDER BY tenant_id, {id}"
        );
        let mut query = sqlx::query(AssertSqlSafe(sql.as_str()));
        for bind in binds {
            query = query.bind(bind);
        }
        let rows = query.fetch_all(&self.pool).await?;
        rows.iter().map(decode).collect()
    }

    /// See [`BodyStore::replace_body`].
    async fn replace_row(
        &self,
        table: BodyTable,
        row: &BodyRow,
        previous: &str,
    ) -> Result<bool, StoreError> {
        let (name, id, tag) = table.names();
        let result = sqlx::query(AssertSqlSafe(format!(
            "UPDATE {name} SET {tag} = $1, body_json = $2 \
             WHERE tenant_id = $3 AND {id} = $4 AND body_json = $5"
        )))
        .bind(row.tag.as_str())
        .bind(row.body.as_str())
        .bind(row.tenant_id.as_str())
        .bind(row.id.as_str())
        .bind(previous)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// See [`BodyStore::delete_body`].
    async fn delete_row(
        &self,
        table: BodyTable,
        tenant_id: &str,
        row_id: &str,
    ) -> Result<bool, StoreError> {
        let (name, id, _) = table.names();
        let result = sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM {name} WHERE tenant_id = $1 AND {id} = $2"
        )))
        .bind(tenant_id)
        .bind(row_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}

impl BodyStore for SqlStore {
    fn insert_body<'a>(&'a self, table: BodyTable, row: &'a BodyRow) -> StoreFuture<'a, bool> {
        Box::pin(self.insert_row(table, row))
    }

    fn body<'a>(
        &'a self,
        table: BodyTable,
        tenant_id: &'a str,
        id: &'a str,
    ) -> StoreFuture<'a, Option<BodyRow>> {
        Box::pin(self.select_row(table, tenant_id, id))
    }

    fn bodies<'a>(
        &'a self,
        table: BodyTable,
        tenant_id: Option<&'a str>,
        tag: Option<&'a str>,
    ) -> StoreFuture<'a, Vec<BodyRow>> {
        Box::pin(self.select_rows(table, tenant_id, tag))
    }

    fn replace_body<'a>(
        &'a self,
        table: BodyTable,
        row: &'a BodyRow,
        previous: &'a str,
    ) -> StoreFuture<'a, bool> {
        Box::pin(self.replace_row(table, row, previous))
    }

    fn delete_body<'a>(
        &'a self,
        table: BodyTable,
        tenant_id: &'a str,
        id: &'a str,
    ) -> StoreFuture<'a, bool> {
        Box::pin(self.delete_row(table, tenant_id, id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds an activation row.
    fn row(tenant: &str, id: &str, state: &str, body: &str) -> BodyRow {
        BodyRow {
            tenant_id: tenant.into(),
            id: id.into(),
            tag: state.into(),
            body: body.into(),
        }
    }

    /// Inserts once, scopes by tenant, swaps only on the read text and deletes.
    #[tokio::test]
    async fn stores_tenant_bodies_with_compare_and_swap() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        let table = BodyTable::Activations;
        assert!(
            store
                .insert_body(table, &row("t1", "a", "ACTIVE", "{\"v\":1}"))
                .await
                .unwrap()
        );
        assert!(
            !store
                .insert_body(table, &row("t1", "a", "ACTIVE", "{}"))
                .await
                .unwrap()
        );
        assert!(
            store
                .insert_body(table, &row("t2", "b", "PAUSED", "{}"))
                .await
                .unwrap()
        );
        assert!(store.body(table, "t2", "a").await.unwrap().is_none());
        assert_eq!(
            store.bodies(table, Some("t1"), None).await.unwrap().len(),
            1
        );
        assert_eq!(
            store
                .bodies(table, None, Some("ACTIVE"))
                .await
                .unwrap()
                .len(),
            1
        );
        let next = row("t1", "a", "PAUSED", "{\"v\":2}");
        assert!(!store.replace_body(table, &next, "{\"v\":0}").await.unwrap());
        assert!(store.replace_body(table, &next, "{\"v\":1}").await.unwrap());
        assert_eq!(
            store.body(table, "t1", "a").await.unwrap().unwrap().tag,
            "PAUSED"
        );
        assert!(store.delete_body(table, "t1", "a").await.unwrap());
        assert!(!store.delete_body(table, "t1", "a").await.unwrap());
        let job = row("t1", "j", "scan", "{}");
        assert!(
            store
                .insert_body(BodyTable::ScriptJobs, &job)
                .await
                .unwrap()
        );
    }
}
