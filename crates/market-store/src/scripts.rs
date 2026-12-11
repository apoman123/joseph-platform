// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Tenant script versions with the semantics of the Python
//! `ScriptRepository` (`scripts/repository.py`).
//!
//! `python_script_versions` keeps every immutable version of a tenant's
//! script as its `ScriptVersion` JSON; `python_script_heads` names the
//! visible latest version. Archiving deletes the head and keeps the
//! versions, so pinned library imports still resolve. Every lookup is
//! scoped by tenant.

use crate::{SqlStore, StoreError, StoreFuture};
use sqlx::{AnyConnection, Row};

/// Outcome of saving a version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScriptSave {
    /// The version and its head were stored.
    Saved,
    /// The head no longer holds the expected version (a stale edit).
    Stale,
    /// The script (on create) or the version already exists.
    Exists,
}

/// Port of the tenant script versions.
pub trait ScriptStore: Send + Sync {
    /// Returns the stored body of `version` of `script_id` of `tenant_id`,
    /// or of its visible head when `version` is None.
    fn script_version<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: &'a str,
        version: Option<i64>,
    ) -> StoreFuture<'a, Option<String>>;

    /// Lists bodies of `tenant_id`: the visible heads, or every version of
    /// `script_id`, by script id and descending version, `limit` of them
    /// from `offset`.
    fn script_versions<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: Option<&'a str>,
        limit: u64,
        offset: u64,
    ) -> StoreFuture<'a, Vec<String>>;

    /// Returns the highest version of `script_id`, archived or not, or 0.
    fn latest_script_version<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: &'a str,
    ) -> StoreFuture<'a, i64>;

    /// Stores `body` as `version` of `script_id` in one transaction: as a new
    /// script (a new head) when `expected` is None, else only while the head
    /// still holds `expected`.
    fn save_script<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: &'a str,
        version: i64,
        body: &'a str,
        expected: Option<i64>,
    ) -> StoreFuture<'a, ScriptSave>;

    /// Deletes the visible head of `script_id`; returns whether it existed.
    fn archive_script<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: &'a str,
    ) -> StoreFuture<'a, bool>;
}

/// Writes the head and version rows of a save on `conn`.
async fn write_version(
    conn: &mut AnyConnection,
    tenant_id: &str,
    script_id: &str,
    version: i64,
    body: &str,
    expected: Option<i64>,
) -> Result<ScriptSave, StoreError> {
    let head = match expected {
        None => sqlx::query(
            "INSERT INTO python_script_heads (tenant_id, script_id, version) VALUES ($1, $2, $3) \
             ON CONFLICT DO NOTHING",
        )
        .bind(tenant_id)
        .bind(script_id)
        .bind(version)
        .execute(&mut *conn)
        .await?
        .rows_affected(),
        Some(expected) => sqlx::query(
            "UPDATE python_script_heads SET version = $1 \
             WHERE tenant_id = $2 AND script_id = $3 AND version = $4",
        )
        .bind(version)
        .bind(tenant_id)
        .bind(script_id)
        .bind(expected)
        .execute(&mut *conn)
        .await?
        .rows_affected(),
    };
    if head != 1 {
        return Ok(if expected.is_some() {
            ScriptSave::Stale
        } else {
            ScriptSave::Exists
        });
    }
    // The body's language (Python versions leave it out), kept as a column
    // too.
    let language = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value["language"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "python".to_owned());
    let stored = sqlx::query(
        "INSERT INTO python_script_versions (tenant_id, script_id, version, body_json, language) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT DO NOTHING",
    )
    .bind(tenant_id)
    .bind(script_id)
    .bind(version)
    .bind(body)
    .bind(language)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(if stored == 1 {
        ScriptSave::Saved
    } else {
        ScriptSave::Exists
    })
}

impl SqlStore {
    /// See [`ScriptStore::script_version`].
    async fn select_script(
        &self,
        tenant_id: &str,
        script_id: &str,
        version: Option<i64>,
    ) -> Result<Option<String>, StoreError> {
        let version = match version {
            Some(version) => version,
            None => {
                let head = sqlx::query(
                    "SELECT version FROM python_script_heads \
                     WHERE tenant_id = $1 AND script_id = $2",
                )
                .bind(tenant_id)
                .bind(script_id)
                .fetch_optional(&self.pool)
                .await?;
                match head {
                    Some(row) => row.try_get::<i64, _>(0)?,
                    None => return Ok(None),
                }
            }
        };
        let row = sqlx::query(
            "SELECT body_json FROM python_script_versions \
             WHERE tenant_id = $1 AND script_id = $2 AND version = $3",
        )
        .bind(tenant_id)
        .bind(script_id)
        .bind(version)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| row.try_get::<String, _>(0).map_err(StoreError::from))
            .transpose()
    }

    /// See [`ScriptStore::script_versions`].
    async fn select_scripts(
        &self,
        tenant_id: &str,
        script_id: Option<&str>,
        limit: u64,
        offset: u64,
    ) -> Result<Vec<String>, StoreError> {
        let limit = i64::try_from(limit).map_err(|_| StoreError::Invalid("limit".into()))?;
        let offset = i64::try_from(offset).map_err(|_| StoreError::Invalid("offset".into()))?;
        let rows = match script_id {
            None => {
                sqlx::query(
                    "SELECT v.body_json FROM python_script_versions v \
                     JOIN python_script_heads h ON v.tenant_id = h.tenant_id \
                     AND v.script_id = h.script_id AND v.version = h.version \
                     WHERE v.tenant_id = $1 ORDER BY v.script_id, v.version DESC \
                     LIMIT $2 OFFSET $3",
                )
                .bind(tenant_id)
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await?
            }
            Some(script_id) => {
                sqlx::query(
                    "SELECT body_json FROM python_script_versions \
                     WHERE tenant_id = $1 AND script_id = $2 \
                     ORDER BY script_id, version DESC LIMIT $3 OFFSET $4",
                )
                .bind(tenant_id)
                .bind(script_id)
                .bind(limit)
                .bind(offset)
                .fetch_all(&self.pool)
                .await?
            }
        };
        rows.iter()
            .map(|row| row.try_get::<String, _>(0).map_err(StoreError::from))
            .collect()
    }

    /// See [`ScriptStore::latest_script_version`].
    async fn max_script_version(
        &self,
        tenant_id: &str,
        script_id: &str,
    ) -> Result<i64, StoreError> {
        let row = sqlx::query(
            "SELECT MAX(version) FROM python_script_versions WHERE tenant_id = $1 AND script_id = $2",
        )
        .bind(tenant_id)
        .bind(script_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get::<Option<i64>, _>(0)?.unwrap_or(0))
    }

    /// See [`ScriptStore::save_script`].
    async fn insert_script(
        &self,
        tenant_id: &str,
        script_id: &str,
        version: i64,
        body: &str,
        expected: Option<i64>,
    ) -> Result<ScriptSave, StoreError> {
        let mut tx = self.pool.begin().await?;
        let outcome = write_version(&mut tx, tenant_id, script_id, version, body, expected).await?;
        if outcome == ScriptSave::Saved {
            tx.commit().await?;
        } else {
            tx.rollback().await?;
        }
        Ok(outcome)
    }

    /// See [`ScriptStore::archive_script`].
    async fn delete_head(&self, tenant_id: &str, script_id: &str) -> Result<bool, StoreError> {
        let result =
            sqlx::query("DELETE FROM python_script_heads WHERE tenant_id = $1 AND script_id = $2")
                .bind(tenant_id)
                .bind(script_id)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }
}

impl ScriptStore for SqlStore {
    fn script_version<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: &'a str,
        version: Option<i64>,
    ) -> StoreFuture<'a, Option<String>> {
        Box::pin(self.select_script(tenant_id, script_id, version))
    }

    fn script_versions<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: Option<&'a str>,
        limit: u64,
        offset: u64,
    ) -> StoreFuture<'a, Vec<String>> {
        Box::pin(self.select_scripts(tenant_id, script_id, limit, offset))
    }

    fn latest_script_version<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: &'a str,
    ) -> StoreFuture<'a, i64> {
        Box::pin(self.max_script_version(tenant_id, script_id))
    }

    fn save_script<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: &'a str,
        version: i64,
        body: &'a str,
        expected: Option<i64>,
    ) -> StoreFuture<'a, ScriptSave> {
        Box::pin(self.insert_script(tenant_id, script_id, version, body, expected))
    }

    fn archive_script<'a>(
        &'a self,
        tenant_id: &'a str,
        script_id: &'a str,
    ) -> StoreFuture<'a, bool> {
        Box::pin(self.delete_head(tenant_id, script_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates, versions with a lock, lists, archives and recreates.
    #[tokio::test]
    async fn stores_tenant_script_versions_like_python() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        let saved = store
            .save_script("t1", "ema", 1, "{\"v\":1}", None)
            .await
            .unwrap();
        assert_eq!(saved, ScriptSave::Saved);
        assert_eq!(
            store.save_script("t1", "ema", 1, "{}", None).await.unwrap(),
            ScriptSave::Exists
        );
        assert_eq!(
            store
                .save_script("t1", "ema", 2, "{\"v\":2}", Some(9))
                .await
                .unwrap(),
            ScriptSave::Stale
        );
        assert_eq!(
            store
                .save_script("t1", "ema", 2, "{\"v\":2}", Some(1))
                .await
                .unwrap(),
            ScriptSave::Saved
        );
        assert_eq!(
            store
                .script_version("t1", "ema", None)
                .await
                .unwrap()
                .as_deref(),
            Some("{\"v\":2}")
        );
        assert!(
            store
                .script_version("t2", "ema", None)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store
                .script_versions("t1", Some("ema"), 10, 0)
                .await
                .unwrap(),
            ["{\"v\":2}", "{\"v\":1}"]
        );
        store
            .save_script("t1", "abc", 1, "{\"a\":1}", None)
            .await
            .unwrap();
        assert_eq!(
            store.script_versions("t1", None, 10, 0).await.unwrap(),
            ["{\"a\":1}", "{\"v\":2}"]
        );
        assert_eq!(
            store.script_versions("t1", None, 1, 1).await.unwrap(),
            ["{\"v\":2}"]
        );
        assert!(store.archive_script("t1", "ema").await.unwrap());
        assert!(!store.archive_script("t1", "ema").await.unwrap());
        assert!(
            store
                .script_version("t1", "ema", None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .script_version("t1", "ema", Some(1))
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(store.latest_script_version("t1", "ema").await.unwrap(), 2);
        assert_eq!(store.latest_script_version("t1", "nope").await.unwrap(), 0);
        assert_eq!(
            store
                .save_script("t1", "ema", 3, "{\"v\":3}", None)
                .await
                .unwrap(),
            ScriptSave::Saved
        );
    }
}
