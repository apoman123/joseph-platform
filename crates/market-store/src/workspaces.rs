// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The Terminal's workspace sets, one per user, with the semantics of the
//! Python `SqlWorkspaceSetRepository` (`workspaces/sql.py`) on the table of
//! Market migration 2 (`terminal_workspace_sets`).
//!
//! Each row keeps the whole set as JSON text and counts its saves in
//! `revision`, which one upsert statement increments, so concurrent saves
//! of one user each get their own revision.

use crate::{SqlStore, StoreError, StoreFuture};
use sqlx::Row;

/// One user's stored workspace set.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSetRow {
    /// Number of saves so far, from 1.
    pub revision: i64,
    /// The set as JSON text.
    pub body: String,
    /// Time of the last save, UTC epoch milliseconds.
    pub updated_at_ms: i64,
}

/// Port of the workspace set table.
pub trait WorkspaceStore: Send + Sync {
    /// Returns the set of `user_id` in `tenant_id`, or `None` before the
    /// first save.
    fn workspace_set<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
    ) -> StoreFuture<'a, Option<WorkspaceSetRow>>;

    /// Replaces the set of `user_id` in `tenant_id` with the JSON text
    /// `body` saved at `now_ms`; returns the new revision (1 for the first
    /// save, else the previous one plus 1).
    fn save_workspace_set<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        body: &'a str,
        now_ms: i64,
    ) -> StoreFuture<'a, i64>;
}

impl SqlStore {
    /// See [`WorkspaceStore::workspace_set`].
    async fn select_workspace_set(
        &self,
        tenant_id: &str,
        user_id: &str,
    ) -> Result<Option<WorkspaceSetRow>, StoreError> {
        let row = sqlx::query(
            "SELECT revision, body, updated_at_ms FROM terminal_workspace_sets \
             WHERE tenant_id = $1 AND user_id = $2",
        )
        .bind(tenant_id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(WorkspaceSetRow {
                revision: row.try_get(0)?,
                body: row.try_get(1)?,
                updated_at_ms: row.try_get(2)?,
            })
        })
        .transpose()
    }

    /// See [`WorkspaceStore::save_workspace_set`].
    async fn upsert_workspace_set(
        &self,
        tenant_id: &str,
        user_id: &str,
        body: &str,
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        let row = sqlx::query(
            "INSERT INTO terminal_workspace_sets \
             (tenant_id, user_id, revision, body, updated_at_ms) VALUES ($1, $2, 1, $3, $4) \
             ON CONFLICT (tenant_id, user_id) DO UPDATE SET \
             revision = terminal_workspace_sets.revision + 1, \
             body = excluded.body, updated_at_ms = excluded.updated_at_ms \
             RETURNING revision",
        )
        .bind(tenant_id)
        .bind(user_id)
        .bind(body)
        .bind(now_ms)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get(0)?)
    }
}

impl WorkspaceStore for SqlStore {
    fn workspace_set<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
    ) -> StoreFuture<'a, Option<WorkspaceSetRow>> {
        Box::pin(self.select_workspace_set(tenant_id, user_id))
    }

    fn save_workspace_set<'a>(
        &'a self,
        tenant_id: &'a str,
        user_id: &'a str,
        body: &'a str,
        now_ms: i64,
    ) -> StoreFuture<'a, i64> {
        Box::pin(self.upsert_workspace_set(tenant_id, user_id, body, now_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts saves per user and keeps users and tenants apart.
    #[tokio::test]
    async fn stores_one_set_per_user() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        assert_eq!(store.workspace_set("t1", "u1").await.unwrap(), None);
        assert_eq!(
            store
                .save_workspace_set("t1", "u1", "{}", 10)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .save_workspace_set("t1", "u2", "{\"u\":2}", 11)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .save_workspace_set("t2", "u1", "{\"t\":2}", 12)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .save_workspace_set("t1", "u1", "{\"v\":2}", 13)
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            store.workspace_set("t1", "u1").await.unwrap(),
            Some(WorkspaceSetRow {
                revision: 2,
                body: "{\"v\":2}".into(),
                updated_at_ms: 13,
            })
        );
        assert_eq!(
            store.workspace_set("t1", "u2").await.unwrap().unwrap().body,
            "{\"u\":2}"
        );
        assert_eq!(
            store.workspace_set("t2", "u1").await.unwrap().unwrap().body,
            "{\"t\":2}"
        );
        assert_eq!(store.workspace_set("t2", "u2").await.unwrap(), None);
    }
}
