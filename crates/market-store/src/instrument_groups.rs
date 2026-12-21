// SPDX-License-Identifier: MIT
//! User-defined instrument groups of each tenant's users, the
//! `user_instrument_groups` table that the Python Market service's
//! `joseph/instrument_groups/store.py` also reads and writes (Market
//! migration 9).
//!
//! A row keeps one contract `UserGroup` as JSON with its `revision`.
//! Writes are compare-and-swap on the revision read, so two writers never
//! silently overwrite each other.

use crate::{SqlStore, StoreError, StoreFuture};
use sqlx::Row;

/// One stored user group.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserGroupRow {
    /// Owning tenant.
    pub tenant_id: String,
    /// Owning user.
    pub user_id: String,
    /// Group id (`ug_` and 16 hexadecimal digits).
    pub group_id: String,
    /// Revision, one more on every change.
    pub revision: i64,
    /// Creation time in UTC epoch milliseconds.
    pub created_at_ms: i64,
    /// Time of the last change in UTC epoch milliseconds.
    pub updated_at_ms: i64,
    /// The contract `UserGroup` as JSON text.
    pub body: String,
}

/// Port of the saved user groups.
pub trait UserGroupStore: Send + Sync {
    /// Lists the bodies of the groups of `user_id` in `tenant_id`, oldest
    /// first (ties by id).
    fn groups<'a>(&'a self, tenant_id: &'a str, user_id: &'a str) -> StoreFuture<'a, Vec<String>>;

    /// Returns the body of group `group_id` of `user_id` in `tenant_id`.
    fn group<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        group_id: &'a str,
    ) -> StoreFuture<'a, Option<String>>;

    /// Inserts `row` unless its user already keeps `max` groups; returns
    /// whether it was inserted.
    fn insert_group<'a>(&'a self, row: &'a UserGroupRow, max: i64) -> StoreFuture<'a, bool>;

    /// Replaces group `row.group_id` with `row` only while it is still at
    /// `previous` revision; returns whether it was replaced.
    fn update_group<'a>(&'a self, row: &'a UserGroupRow, previous: i64) -> StoreFuture<'a, bool>;

    /// Deletes group `group_id` of `user_id` in `tenant_id`; returns
    /// whether it existed.
    fn delete_group<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        group_id: &'a str,
    ) -> StoreFuture<'a, bool>;
}

impl SqlStore {
    /// See [`UserGroupStore::groups`].
    async fn select_user_groups(
        &self,
        tenant_id: &str,
        user_id: &str,
    ) -> Result<Vec<String>, StoreError> {
        let rows = sqlx::query(
            "SELECT body_json FROM user_instrument_groups WHERE tenant_id = $1 AND user_id = $2 \
             ORDER BY created_at_ms, group_id",
        )
        .bind(tenant_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| row.try_get::<String, _>(0).map_err(StoreError::from))
            .collect()
    }

    /// See [`UserGroupStore::group`].
    async fn select_user_group(
        &self,
        tenant_id: &str,
        user_id: &str,
        group_id: &str,
    ) -> Result<Option<String>, StoreError> {
        let row = sqlx::query(
            "SELECT body_json FROM user_instrument_groups \
             WHERE tenant_id = $1 AND user_id = $2 AND group_id = $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(group_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| row.try_get::<String, _>(0).map_err(StoreError::from))
            .transpose()
    }

    /// See [`UserGroupStore::insert_group`].
    async fn add_user_group(&self, row: &UserGroupRow, max: i64) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await?;
        let count: i64 = sqlx::query(
            "SELECT COUNT(*) FROM user_instrument_groups WHERE tenant_id = $1 AND user_id = $2",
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
            "INSERT INTO user_instrument_groups (tenant_id, user_id, group_id, revision, \
             created_at_ms, updated_at_ms, body_json) VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(row.tenant_id.as_str())
        .bind(row.user_id.as_str())
        .bind(row.group_id.as_str())
        .bind(i32::try_from(row.revision).map_err(|_| StoreError::Invalid("revision".into()))?)
        .bind(row.created_at_ms)
        .bind(row.updated_at_ms)
        .bind(row.body.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// See [`UserGroupStore::update_group`].
    async fn replace_user_group(
        &self,
        row: &UserGroupRow,
        previous: i64,
    ) -> Result<bool, StoreError> {
        let revision =
            i32::try_from(row.revision).map_err(|_| StoreError::Invalid("revision".into()))?;
        let previous =
            i32::try_from(previous).map_err(|_| StoreError::Invalid("revision".into()))?;
        let result = sqlx::query(
            "UPDATE user_instrument_groups SET revision = $1, updated_at_ms = $2, body_json = $3 \
             WHERE tenant_id = $4 AND user_id = $5 AND group_id = $6 AND revision = $7",
        )
        .bind(revision)
        .bind(row.updated_at_ms)
        .bind(row.body.as_str())
        .bind(row.tenant_id.as_str())
        .bind(row.user_id.as_str())
        .bind(row.group_id.as_str())
        .bind(previous)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// See [`UserGroupStore::delete_group`].
    async fn remove_user_group(
        &self,
        tenant_id: &str,
        user_id: &str,
        group_id: &str,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "DELETE FROM user_instrument_groups WHERE tenant_id = $1 AND user_id = $2 AND group_id = $3",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(group_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}

impl UserGroupStore for SqlStore {
    fn groups<'a>(&'a self, tenant_id: &'a str, user_id: &'a str) -> StoreFuture<'a, Vec<String>> {
        Box::pin(self.select_user_groups(tenant_id, user_id))
    }

    fn group<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        group_id: &'a str,
    ) -> StoreFuture<'a, Option<String>> {
        Box::pin(self.select_user_group(tenant_id, user_id, group_id))
    }

    fn insert_group<'a>(&'a self, row: &'a UserGroupRow, max: i64) -> StoreFuture<'a, bool> {
        Box::pin(self.add_user_group(row, max))
    }

    fn update_group<'a>(&'a self, row: &'a UserGroupRow, previous: i64) -> StoreFuture<'a, bool> {
        Box::pin(self.replace_user_group(row, previous))
    }

    fn delete_group<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        group_id: &'a str,
    ) -> StoreFuture<'a, bool> {
        Box::pin(self.remove_user_group(tenant_id, user_id, group_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a row of `id` for user `user` at `revision`.
    fn row(user: &str, id: &str, revision: i64, created: i64) -> UserGroupRow {
        UserGroupRow {
            tenant_id: "tenant".into(),
            user_id: user.into(),
            group_id: id.into(),
            revision,
            created_at_ms: created,
            updated_at_ms: created,
            body: format!("{{\"group_id\":\"{id}\",\"revision\":{revision}}}"),
        }
    }

    /// Inserts, lists, swaps on the revision, caps and deletes per user.
    #[tokio::test]
    async fn stores_rows_per_user_with_revision_checks() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        assert!(
            store
                .insert_group(&row("u1", "ug_b", 1, 5), 2)
                .await
                .unwrap()
        );
        assert!(
            store
                .insert_group(&row("u1", "ug_a", 1, 5), 2)
                .await
                .unwrap()
        );
        assert!(
            !store
                .insert_group(&row("u1", "ug_c", 1, 6), 2)
                .await
                .unwrap()
        );
        assert!(
            store
                .insert_group(&row("u2", "ug_c", 1, 1), 2)
                .await
                .unwrap()
        );
        let listed = store.groups("tenant", "u1").await.unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed[0].contains("ug_a"));
        assert!(
            store
                .update_group(&row("u1", "ug_a", 2, 5), 1)
                .await
                .unwrap()
        );
        assert!(
            !store
                .update_group(&row("u1", "ug_a", 2, 5), 1)
                .await
                .unwrap()
        );
        assert!(
            store
                .group("tenant", "u1", "ug_a")
                .await
                .unwrap()
                .unwrap()
                .contains("\"revision\":2")
        );
        assert_eq!(store.group("tenant", "u2", "ug_a").await.unwrap(), None);
        assert!(store.delete_group("tenant", "u1", "ug_a").await.unwrap());
        assert!(!store.delete_group("tenant", "u1", "ug_a").await.unwrap());
    }
}
