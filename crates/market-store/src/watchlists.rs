// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Saved watchlists of each tenant's users, the `watchlists` table that
//! the Python Market service's `joseph/watchlists/service.py` also reads
//! and writes (Market migration 3).
//!
//! A row keeps one contract `Watchlist` as JSON with its `revision`.
//! Writes are compare-and-swap on the revision read, so two writers never
//! silently overwrite each other.

use crate::{SqlStore, StoreError, StoreFuture};
use sqlx::Row;

/// One stored watchlist.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WatchlistRow {
    /// Owning tenant.
    pub tenant_id: String,
    /// Owning user.
    pub user_id: String,
    /// List id.
    pub watchlist_id: String,
    /// Revision, one more on every change.
    pub revision: i64,
    /// Creation time in UTC epoch milliseconds.
    pub created_at_ms: i64,
    /// Time of the last change in UTC epoch milliseconds.
    pub updated_at_ms: i64,
    /// The contract `Watchlist` as JSON text.
    pub body: String,
}

/// Port of the saved watchlists.
pub trait WatchlistStore: Send + Sync {
    /// Lists the bodies of the lists of `user_id` in `tenant_id`, oldest
    /// first (ties by id).
    fn watchlists<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
    ) -> StoreFuture<'a, Vec<String>>;

    /// Returns the body of list `watchlist_id` of `user_id` in `tenant_id`.
    fn watchlist<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        watchlist_id: &'a str,
    ) -> StoreFuture<'a, Option<String>>;

    /// Inserts `row` unless its user already keeps `max` lists; returns
    /// whether it was inserted.
    fn insert_watchlist<'a>(&'a self, row: &'a WatchlistRow, max: i64) -> StoreFuture<'a, bool>;

    /// Replaces list `row.watchlist_id` with `row` only while it is still
    /// at `previous` revision; returns whether it was replaced.
    fn update_watchlist<'a>(
        &'a self,
        row: &'a WatchlistRow,
        previous: i64,
    ) -> StoreFuture<'a, bool>;

    /// Deletes list `watchlist_id` of `user_id` in `tenant_id`; returns
    /// whether it existed.
    fn delete_watchlist<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        watchlist_id: &'a str,
    ) -> StoreFuture<'a, bool>;
}

impl SqlStore {
    /// See [`WatchlistStore::watchlists`].
    async fn select_watchlists(
        &self,
        tenant_id: &str,
        user_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        let rows = sqlx::query(
            "SELECT body_json FROM watchlists WHERE tenant_id = $1 AND user_id = $2 \
             ORDER BY created_at_ms, watchlist_id",
        )
        .bind(tenant_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| row.try_get::<String, _>(0).map_err(StoreError::from))
            .collect()
    }

    /// See [`WatchlistStore::watchlist`].
    async fn select_watchlist(
        &self,
        tenant_id: &str,
        user_id: &str,
        watchlist_id: &str,
    ) -> Result<Option<String>, StoreError> {
        let row = sqlx::query(
            "SELECT body_json FROM watchlists \
             WHERE tenant_id = $1 AND user_id = $2 AND watchlist_id = $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(watchlist_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| row.try_get::<String, _>(0).map_err(StoreError::from))
            .transpose()
    }

    /// See [`WatchlistStore::insert_watchlist`].
    async fn add_watchlist(&self, row: &WatchlistRow, max: i64) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await?;
        let count: i64 =
            sqlx::query("SELECT COUNT(*) FROM watchlists WHERE tenant_id = $1 AND user_id = $2")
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
            "INSERT INTO watchlists (tenant_id, user_id, watchlist_id, revision, \
             created_at_ms, updated_at_ms, body_json) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(row.tenant_id.as_str())
        .bind(row.user_id.as_str())
        .bind(row.watchlist_id.as_str())
        .bind(i32::try_from(row.revision).map_err(|_| StoreError::Invalid("revision".into()))?)
        .bind(row.created_at_ms)
        .bind(row.updated_at_ms)
        .bind(row.body.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// See [`WatchlistStore::update_watchlist`].
    async fn replace_watchlist(
        &self,
        row: &WatchlistRow,
        previous: i64,
    ) -> Result<bool, StoreError> {
        let revision =
            i32::try_from(row.revision).map_err(|_| StoreError::Invalid("revision".into()))?;
        let previous =
            i32::try_from(previous).map_err(|_| StoreError::Invalid("revision".into()))?;
        let result = sqlx::query(
            "UPDATE watchlists SET revision = $1, updated_at_ms = $2, body_json = $3 \
             WHERE tenant_id = $4 AND user_id = $5 AND watchlist_id = $6 AND revision = $7",
        )
        .bind(revision)
        .bind(row.updated_at_ms)
        .bind(row.body.as_str())
        .bind(row.tenant_id.as_str())
        .bind(row.user_id.as_str())
        .bind(row.watchlist_id.as_str())
        .bind(previous)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// See [`WatchlistStore::delete_watchlist`].
    async fn remove_watchlist(
        &self,
        tenant_id: &str,
        user_id: &str,
        watchlist_id: &str,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "DELETE FROM watchlists WHERE tenant_id = $1 AND user_id = $2 AND watchlist_id = $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(watchlist_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}

impl WatchlistStore for SqlStore {
    fn watchlists<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
    ) -> StoreFuture<'a, Vec<String>> {
        Box::pin(self.select_watchlists(tenant_id, user_id))
    }

    fn watchlist<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        watchlist_id: &'a str,
    ) -> StoreFuture<'a, Option<String>> {
        Box::pin(self.select_watchlist(tenant_id, user_id, watchlist_id))
    }

    fn insert_watchlist<'a>(&'a self, row: &'a WatchlistRow, max: i64) -> StoreFuture<'a, bool> {
        Box::pin(self.add_watchlist(row, max))
    }

    fn update_watchlist<'a>(
        &'a self,
        row: &'a WatchlistRow,
        previous: i64,
    ) -> StoreFuture<'a, bool> {
        Box::pin(self.replace_watchlist(row, previous))
    }

    fn delete_watchlist<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        watchlist_id: &'a str,
    ) -> StoreFuture<'a, bool> {
        Box::pin(self.remove_watchlist(tenant_id, user_id, watchlist_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a row of `id` for user `user` at `revision`.
    fn row(user: &str, id: &str, revision: i64, created: i64) -> WatchlistRow {
        WatchlistRow {
            tenant_id: "tenant".into(),
            user_id: user.into(),
            watchlist_id: id.into(),
            revision,
            created_at_ms: created,
            updated_at_ms: created,
            body: format!("{{\"watchlist_id\":\"{id}\",\"revision\":{revision}}}"),
        }
    }

    /// Inserts, lists, swaps on the revision, caps and deletes per user.
    #[tokio::test]
    async fn stores_rows_per_user_with_revision_checks() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        assert!(
            store
                .insert_watchlist(&row("u1", "wl_b", 1, 5), 2)
                .await
                .unwrap()
        );
        assert!(
            store
                .insert_watchlist(&row("u1", "wl_a", 1, 5), 2)
                .await
                .unwrap()
        );
        assert!(
            !store
                .insert_watchlist(&row("u1", "wl_c", 1, 6), 2)
                .await
                .unwrap()
        );
        assert!(
            store
                .insert_watchlist(&row("u2", "wl_c", 1, 1), 2)
                .await
                .unwrap()
        );
        let listed = store.watchlists("tenant", "u1").await.unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed[0].contains("wl_a"));
        assert!(
            store
                .update_watchlist(&row("u1", "wl_a", 2, 5), 1)
                .await
                .unwrap()
        );
        assert!(
            !store
                .update_watchlist(&row("u1", "wl_a", 2, 5), 1)
                .await
                .unwrap()
        );
        assert!(
            store
                .watchlist("tenant", "u1", "wl_a")
                .await
                .unwrap()
                .unwrap()
                .contains("\"revision\":2")
        );
        assert_eq!(store.watchlist("tenant", "u2", "wl_a").await.unwrap(), None);
        assert!(
            store
                .delete_watchlist("tenant", "u1", "wl_a")
                .await
                .unwrap()
        );
        assert!(
            !store
                .delete_watchlist("tenant", "u1", "wl_a")
                .await
                .unwrap()
        );
    }
}
