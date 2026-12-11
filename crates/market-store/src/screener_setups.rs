// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Saved screener setups of each tenant's users, the `screener_setups`
//! table that the Python Market service's `joseph/screening/setups.py`
//! also reads and writes (Market migration 6).
//!
//! A row keeps one contract `ScreenerSetup` as JSON with its `revision`.
//! Writes are compare-and-swap on the revision read, so two writers never
//! silently overwrite each other.

use crate::{SqlStore, StoreError, StoreFuture};
use sqlx::Row;

/// One stored screener setup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScreenerSetupRow {
    /// Owning tenant.
    pub tenant_id: String,
    /// Owning user.
    pub user_id: String,
    /// Setup id.
    pub setup_id: String,
    /// Revision, one more on every change.
    pub revision: i64,
    /// Creation time in UTC epoch milliseconds.
    pub created_at_ms: i64,
    /// Time of the last change in UTC epoch milliseconds.
    pub updated_at_ms: i64,
    /// The contract `ScreenerSetup` as JSON text.
    pub body: String,
}

/// Port of the saved screener setups.
pub trait ScreenerSetupStore: Send + Sync {
    /// Lists the bodies of the setups of `user_id` in `tenant_id`, oldest
    /// first (ties by id).
    fn setups<'a>(&'a self, tenant_id: &'a str, user_id: &'a str) -> StoreFuture<'a, Vec<String>>;

    /// Returns the body of setup `setup_id` of `user_id` in `tenant_id`.
    fn setup<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        setup_id: &'a str,
    ) -> StoreFuture<'a, Option<String>>;

    /// Inserts `row` unless its user already keeps `max` setups; returns
    /// whether it was inserted.
    fn insert_setup<'a>(&'a self, row: &'a ScreenerSetupRow, max: i64) -> StoreFuture<'a, bool>;

    /// Replaces setup `row.setup_id` with `row` only while it is still
    /// at `previous` revision; returns whether it was replaced.
    fn update_setup<'a>(
        &'a self,
        row: &'a ScreenerSetupRow,
        previous: i64,
    ) -> StoreFuture<'a, bool>;

    /// Deletes setup `setup_id` of `user_id` in `tenant_id`; returns
    /// whether it existed.
    fn delete_setup<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        setup_id: &'a str,
    ) -> StoreFuture<'a, bool>;
}

impl SqlStore {
    /// See [`ScreenerSetupStore::watchlists`].
    async fn select_setups(
        &self,
        tenant_id: &str,
        user_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        let rows = sqlx::query(
            "SELECT body_json FROM screener_setups WHERE tenant_id = $1 AND user_id = $2 \
             ORDER BY created_at_ms, setup_id",
        )
        .bind(tenant_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| row.try_get::<String, _>(0).map_err(StoreError::from))
            .collect()
    }

    /// See [`ScreenerSetupStore::watchlist`].
    async fn select_setup(
        &self,
        tenant_id: &str,
        user_id: &str,
        setup_id: &str,
    ) -> Result<Option<String>, StoreError> {
        let row = sqlx::query(
            "SELECT body_json FROM screener_setups \
             WHERE tenant_id = $1 AND user_id = $2 AND setup_id = $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(setup_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| row.try_get::<String, _>(0).map_err(StoreError::from))
            .transpose()
    }

    /// See [`ScreenerSetupStore::insert_setup`].
    async fn add_setup(&self, row: &ScreenerSetupRow, max: i64) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await?;
        let count: i64 = sqlx::query(
            "SELECT COUNT(*) FROM screener_setups WHERE tenant_id = $1 AND user_id = $2",
        )
        .bind(row.tenant_id.as_str())
        .bind(row.user_id.as_str())
        .fetch_one(&mut *tx)
        .await?
        .try_get(0)?;
        if count >= max {
            tx.rollback().await?;
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO screener_setups (tenant_id, user_id, setup_id, revision, \
             created_at_ms, updated_at_ms, body_json) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(row.tenant_id.as_str())
        .bind(row.user_id.as_str())
        .bind(row.setup_id.as_str())
        .bind(i32::try_from(row.revision).map_err(|_| StoreError::Invalid("revision".into()))?)
        .bind(row.created_at_ms)
        .bind(row.updated_at_ms)
        .bind(row.body.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// See [`ScreenerSetupStore::update_setup`].
    async fn replace_setup(
        &self,
        row: &ScreenerSetupRow,
        previous: i64,
    ) -> Result<bool, StoreError> {
        let revision =
            i32::try_from(row.revision).map_err(|_| StoreError::Invalid("revision".into()))?;
        let previous =
            i32::try_from(previous).map_err(|_| StoreError::Invalid("revision".into()))?;
        let result = sqlx::query(
            "UPDATE screener_setups SET revision = $1, updated_at_ms = $2, body_json = $3 \
             WHERE tenant_id = $4 AND user_id = $5 AND setup_id = $6 AND revision = $7",
        )
        .bind(revision)
        .bind(row.updated_at_ms)
        .bind(row.body.as_str())
        .bind(row.tenant_id.as_str())
        .bind(row.user_id.as_str())
        .bind(row.setup_id.as_str())
        .bind(previous)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// See [`ScreenerSetupStore::delete_setup`].
    async fn remove_setup(
        &self,
        tenant_id: &str,
        user_id: &str,
        setup_id: &str,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "DELETE FROM screener_setups WHERE tenant_id = $1 AND user_id = $2 AND setup_id = $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(setup_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}

impl ScreenerSetupStore for SqlStore {
    fn setups<'a>(&'a self, tenant_id: &'a str, user_id: &'a str) -> StoreFuture<'a, Vec<String>> {
        Box::pin(self.select_setups(tenant_id, user_id))
    }

    fn setup<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        setup_id: &'a str,
    ) -> StoreFuture<'a, Option<String>> {
        Box::pin(self.select_setup(tenant_id, user_id, setup_id))
    }

    fn insert_setup<'a>(&'a self, row: &'a ScreenerSetupRow, max: i64) -> StoreFuture<'a, bool> {
        Box::pin(self.add_setup(row, max))
    }

    fn update_setup<'a>(
        &'a self,
        row: &'a ScreenerSetupRow,
        previous: i64,
    ) -> StoreFuture<'a, bool> {
        Box::pin(self.replace_setup(row, previous))
    }

    fn delete_setup<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        setup_id: &'a str,
    ) -> StoreFuture<'a, bool> {
        Box::pin(self.remove_setup(tenant_id, user_id, setup_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a row of `id` for user `user` at `revision`.
    fn row(user: &str, id: &str, revision: i64, created: i64) -> ScreenerSetupRow {
        ScreenerSetupRow {
            tenant_id: "tenant".into(),
            user_id: user.into(),
            setup_id: id.into(),
            revision,
            created_at_ms: created,
            updated_at_ms: created,
            body: format!("{{\"setup_id\":\"{id}\",\"revision\":{revision}}}"),
        }
    }

    /// Inserts, lists, swaps on the revision, caps and deletes per user.
    #[tokio::test]
    async fn stores_rows_per_user_with_revision_checks() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        assert!(
            store
                .insert_setup(&row("u1", "ss_b", 1, 5), 2)
                .await
                .unwrap()
        );
        assert!(
            store
                .insert_setup(&row("u1", "ss_a", 1, 5), 2)
                .await
                .unwrap()
        );
        assert!(
            !store
                .insert_setup(&row("u1", "ss_c", 1, 6), 2)
                .await
                .unwrap()
        );
        assert!(
            store
                .insert_setup(&row("u2", "ss_c", 1, 1), 2)
                .await
                .unwrap()
        );
        let listed = store.setups("tenant", "u1").await.unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed[0].contains("ss_a"));
        assert!(
            store
                .update_setup(&row("u1", "ss_a", 2, 5), 1)
                .await
                .unwrap()
        );
        assert!(
            !store
                .update_setup(&row("u1", "ss_a", 2, 5), 1)
                .await
                .unwrap()
        );
        assert!(
            store
                .setup("tenant", "u1", "ss_a")
                .await
                .unwrap()
                .unwrap()
                .contains("\"revision\":2")
        );
        assert_eq!(store.setup("tenant", "u2", "ss_a").await.unwrap(), None);
        assert!(store.delete_setup("tenant", "u1", "ss_a").await.unwrap());
        assert!(!store.delete_setup("tenant", "u1", "ss_a").await.unwrap());
    }
}
