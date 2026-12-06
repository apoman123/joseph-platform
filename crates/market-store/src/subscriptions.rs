// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Alert subscriptions with the semantics of the Python
//! `SqlSubscriptionRepository` (`alerts/adapters/sql.py`).
//!
//! Each row keeps the whole subscription as JSON text. New rows are stored
//! under a tenant-derived key (`sub-` and 60 hex digits of a SHA-256), so
//! two tenants may use the same public id; legacy rows keyed by the public
//! id are still found, updated and deleted for their own tenant.

use crate::{SqlStore, StoreError, StoreFuture, pyjson};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::Row;

/// One stored subscription.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionRow {
    /// Storage key: tenant-derived for new rows, the public id for legacy rows.
    pub storage_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// The subscription as JSON text.
    pub body: String,
}

/// Port of the subscription table.
pub trait SubscriptionStore: Send + Sync {
    /// Lists the subscriptions of `tenant_id`, ordered by storage key.
    fn subscriptions<'a>(&'a self, tenant_id: &'a str) -> StoreFuture<'a, Vec<SubscriptionRow>>;

    /// Creates or replaces subscription `subscription_id` of `tenant_id`
    /// with the JSON text `body`.
    fn upsert_subscription<'a>(
        &'a self,
        tenant_id: &'a str,
        subscription_id: &'a str,
        body: &'a str,
    ) -> StoreFuture<'a, ()>;

    /// Deletes subscription `subscription_id` of `tenant_id`; returns
    /// whether a row was removed.
    fn delete_subscription<'a>(
        &'a self,
        tenant_id: &'a str,
        subscription_id: &'a str,
    ) -> StoreFuture<'a, bool>;
}

/// Returns the storage key of `subscription_id` of `tenant_id` (Python
/// `_subscription_key`).
pub fn subscription_key(tenant_id: &str, subscription_id: &str) -> String {
    let payload = pyjson::dumps(&json!([tenant_id, subscription_id]));
    let digest: String = Sha256::digest(payload.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sub-{}", &digest[..60])
}

impl SqlStore {
    /// See [`SubscriptionStore::subscriptions`].
    async fn select_subscriptions(
        &self,
        tenant_id: &str,
    ) -> Result<Vec<SubscriptionRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT subscription_id, tenant_id, body_json FROM alert_subscriptions \
             WHERE tenant_id = $1 ORDER BY subscription_id",
        )
        .bind(tenant_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(SubscriptionRow {
                    storage_id: row.try_get(0)?,
                    tenant_id: row.try_get(1)?,
                    body: row.try_get(2)?,
                })
            })
            .collect()
    }

    /// See [`SubscriptionStore::upsert_subscription`].
    async fn write_subscription(
        &self,
        tenant_id: &str,
        subscription_id: &str,
        body: &str,
    ) -> Result<(), StoreError> {
        let storage_id = subscription_key(tenant_id, subscription_id);
        let mut tx = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE alert_subscriptions SET tenant_id = $1, body_json = $2 \
             WHERE tenant_id = $3 AND subscription_id IN ($4, $5)",
        )
        .bind(tenant_id)
        .bind(body)
        .bind(tenant_id)
        .bind(storage_id.as_str())
        .bind(subscription_id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            sqlx::query(
                "INSERT INTO alert_subscriptions (subscription_id, tenant_id, body_json) \
                 VALUES ($1, $2, $3)",
            )
            .bind(storage_id.as_str())
            .bind(tenant_id)
            .bind(body)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// See [`SubscriptionStore::delete_subscription`].
    async fn remove_subscription(
        &self,
        tenant_id: &str,
        subscription_id: &str,
    ) -> Result<bool, StoreError> {
        let storage_id = subscription_key(tenant_id, subscription_id);
        let result = sqlx::query(
            "DELETE FROM alert_subscriptions WHERE tenant_id = $1 AND subscription_id IN ($2, $3)",
        )
        .bind(tenant_id)
        .bind(storage_id.as_str())
        .bind(subscription_id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}

impl SubscriptionStore for SqlStore {
    fn subscriptions<'a>(&'a self, tenant_id: &'a str) -> StoreFuture<'a, Vec<SubscriptionRow>> {
        Box::pin(self.select_subscriptions(tenant_id))
    }

    fn upsert_subscription<'a>(
        &'a self,
        tenant_id: &'a str,
        subscription_id: &'a str,
        body: &'a str,
    ) -> StoreFuture<'a, ()> {
        Box::pin(self.write_subscription(tenant_id, subscription_id, body))
    }

    fn delete_subscription<'a>(
        &'a self,
        tenant_id: &'a str,
        subscription_id: &'a str,
    ) -> StoreFuture<'a, bool> {
        Box::pin(self.remove_subscription(tenant_id, subscription_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scopes rows by tenant, replaces in place and keeps legacy keys working.
    #[tokio::test]
    async fn stores_tenant_scoped_subscriptions() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        // Python: "sub-" + sha256(json.dumps(["t1", "s1"]))[:60].
        assert_eq!(
            subscription_key("t1", "s1"),
            "sub-abeb5c91f599550052d109356b510a9aed952970e9913b0b8477f63f480f"
        );
        assert_eq!(
            subscription_key("tenant-é", "s1"),
            "sub-19667a1e3701073c3135321c6157117990fe1aacc7468a0ba6a0253e1029"
        );
        store.upsert_subscription("t1", "s1", "{}").await.unwrap();
        store.upsert_subscription("t2", "s1", "{}").await.unwrap();
        store
            .upsert_subscription("t1", "s1", "{\"v\": 2}")
            .await
            .unwrap();
        let rows = store.subscriptions("t1").await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].body, "{\"v\": 2}");
        assert_eq!(rows[0].storage_id, subscription_key("t1", "s1"));
        sqlx::query(
            "INSERT INTO alert_subscriptions (subscription_id, tenant_id, body_json) \
             VALUES ('legacy', 't1', '{}')",
        )
        .execute(&store.pool)
        .await
        .unwrap();
        store
            .upsert_subscription("t1", "legacy", "{\"v\": 3}")
            .await
            .unwrap();
        assert_eq!(store.subscriptions("t1").await.unwrap().len(), 2);
        assert!(!store.delete_subscription("t2", "legacy").await.unwrap());
        assert!(store.delete_subscription("t1", "legacy").await.unwrap());
        assert!(store.delete_subscription("t1", "s1").await.unwrap());
        assert!(!store.delete_subscription("t1", "s1").await.unwrap());
        assert_eq!(store.subscriptions("t2").await.unwrap().len(), 1);
    }
}
