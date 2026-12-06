// SPDX-License-Identifier: MIT
//! Alert delivery outbox with the semantics of the Python `SqlOutbox`.
//!
//! Rows are deduplicated by idempotency key and delivery ID. `due` leases
//! pending rows by moving `next_attempt_ms`, matching the value it read so a
//! concurrent lease is never extended; delivery stays at least once.

use crate::{
    AlertOutbox, SqlStore, StoreError, StoreFuture,
    sql::{from_db, from_db_opt, json_text, parse_json, to_db},
};
use serde_json::Value;
use sqlx::{AnyConnection, AssertSqlSafe, Row, any::AnyRow};

/// Longest stored error text, as in the Python outbox.
const ERROR_LEN: usize = 2_000;

/// Columns read for a delivery record.
const COLUMNS: &str = "delivery_id, idempotency_key, tenant_id, channel, target, payload_json, \
    status, attempts, next_attempt_ms, last_error, created_at_ms, delivered_at_ms";

/// Lifecycle state of a delivery, stored as its Python token.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryStatus {
    /// Waiting for a first or further attempt.
    Pending,
    /// Delivered to the channel.
    Delivered,
    /// Dead-lettered after exhausting retries.
    Dead,
}

impl DeliveryStatus {
    /// Returns the stored token of this status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Delivered => "DELIVERED",
            Self::Dead => "DEAD",
        }
    }

    /// Parses the stored token `text`.
    fn parse(text: &str) -> Result<Self, StoreError> {
        match text {
            "PENDING" => Ok(Self::Pending),
            "DELIVERED" => Ok(Self::Delivered),
            "DEAD" => Ok(Self::Dead),
            _ => Err(StoreError::Corrupt(format!(
                "unknown delivery status {text:?}"
            ))),
        }
    }
}

/// One delivery of a signal to a channel and target.
#[derive(Clone, Debug, PartialEq)]
pub struct DeliveryRecord {
    /// Identifier derived from the idempotency key.
    pub delivery_id: String,
    /// `signal_id:channel:target` key that deduplicates deliveries.
    pub idempotency_key: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Channel token such as `TELEGRAM` or `WEBHOOK`.
    pub channel: String,
    /// Recipient on the channel.
    pub target: String,
    /// Contract `Signal` object delivered.
    pub payload: Value,
    /// Lifecycle state.
    pub status: DeliveryStatus,
    /// Attempts made so far.
    pub attempts: u32,
    /// Earliest next attempt in UTC epoch milliseconds.
    pub next_attempt_ms: u64,
    /// Redacted last error.
    pub last_error: Option<String>,
    /// Enqueue time in UTC epoch milliseconds.
    pub created_at_ms: u64,
    /// Delivery time in UTC epoch milliseconds.
    pub delivered_at_ms: Option<u64>,
}

/// Decodes an `alert_outbox` row.
fn decode(row: &AnyRow) -> Result<DeliveryRecord, StoreError> {
    let attempts: i64 = row.try_get("attempts")?;
    let status: String = row.try_get("status")?;
    let payload: String = row.try_get("payload_json")?;
    Ok(DeliveryRecord {
        delivery_id: row.try_get("delivery_id")?,
        idempotency_key: row.try_get("idempotency_key")?,
        tenant_id: row.try_get("tenant_id")?,
        channel: row.try_get("channel")?,
        target: row.try_get("target")?,
        payload: parse_json(&payload, "payload_json")?,
        status: DeliveryStatus::parse(&status)?,
        attempts: u32::try_from(attempts)
            .map_err(|_| StoreError::Corrupt("attempts out of range".into()))?,
        next_attempt_ms: from_db(row.try_get("next_attempt_ms")?, "next_attempt_ms")?,
        last_error: row.try_get("last_error")?,
        created_at_ms: from_db(row.try_get("created_at_ms")?, "created_at_ms")?,
        delivered_at_ms: from_db_opt(row.try_get("delivered_at_ms")?, "delivered_at_ms")?,
    })
}

/// Returns at most the first `ERROR_LEN` characters of `error`.
fn truncate(error: &str) -> String {
    error.chars().take(ERROR_LEN).collect()
}

/// Inserts `record` on `conn` unless its key or ID exists; returns whether
/// it was new. Joins the transaction open on `conn`, if any.
pub(crate) async fn enqueue_on(
    conn: &mut AnyConnection,
    record: &DeliveryRecord,
) -> Result<bool, StoreError> {
    let result = sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO alert_outbox ({COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, \
             $10, $11, $12) ON CONFLICT DO NOTHING"
    )))
    .bind(record.delivery_id.as_str())
    .bind(record.idempotency_key.as_str())
    .bind(record.tenant_id.as_str())
    .bind(record.channel.as_str())
    .bind(record.target.as_str())
    .bind(json_text(&record.payload)?)
    .bind(record.status.as_str())
    .bind(i64::from(record.attempts))
    .bind(to_db(record.next_attempt_ms, "next_attempt_ms")?)
    .bind(record.last_error.as_deref())
    .bind(to_db(record.created_at_ms, "created_at_ms")?)
    .bind(
        record
            .delivered_at_ms
            .map(|ms| to_db(ms, "delivered_at_ms"))
            .transpose()?,
    )
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

impl SqlStore {
    /// Inserts `record` unless its key or ID exists.
    async fn enqueue_delivery(&self, record: &DeliveryRecord) -> Result<bool, StoreError> {
        let mut conn = self.pool.acquire().await?;
        enqueue_on(&mut conn, record).await
    }

    /// Claims due deliveries at `now_ms` for `lease_ms`, up to `limit`.
    /// Claims due deliveries at `now_ms` for `lease_ms`, up to `limit`, on
    /// `channels` only when given.
    async fn claim_due(
        &self,
        now_ms: u64,
        limit: u64,
        lease_ms: u64,
        channels: Option<&[&str]>,
    ) -> Result<Vec<DeliveryRecord>, StoreError> {
        if channels.is_some_and(<[&str]>::is_empty) {
            return Ok(Vec::new());
        }
        let now = to_db(now_ms, "now_ms")?;
        let lease_until = to_db(now_ms.saturating_add(lease_ms), "lease")?;
        let filter = channels.map_or_else(String::new, |channels| {
            let marks: Vec<String> = (0..channels.len()).map(|i| format!("${}", i + 3)).collect();
            format!(" AND channel IN ({})", marks.join(", "))
        });
        let mut tx = self.pool.begin().await?;
        let sql = format!(
            "SELECT {COLUMNS} FROM alert_outbox WHERE status = 'PENDING' AND next_attempt_ms <= $1\
             {filter} ORDER BY next_attempt_ms, created_at_ms, delivery_id LIMIT $2"
        );
        let mut query = sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(now)
            .bind(to_db(limit, "limit")?);
        for channel in channels.unwrap_or_default() {
            query = query.bind(*channel);
        }
        let rows = query.fetch_all(&mut *tx).await?;
        let records = rows.iter().map(decode).collect::<Result<Vec<_>, _>>()?;
        for record in &records {
            sqlx::query(
                "UPDATE alert_outbox SET next_attempt_ms = $1 WHERE delivery_id = $2 \
                 AND next_attempt_ms = $3",
            )
            .bind(lease_until)
            .bind(record.delivery_id.as_str())
            .bind(to_db(record.next_attempt_ms, "next_attempt_ms")?)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(records)
    }

    /// Marks `delivery_id` delivered at `now_ms` after `attempts`.
    async fn delivered(
        &self,
        delivery_id: &str,
        now_ms: u64,
        attempts: u32,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE alert_outbox SET status = 'DELIVERED', attempts = $1, delivered_at_ms = $2, \
             last_error = NULL WHERE delivery_id = $3",
        )
        .bind(i64::from(attempts))
        .bind(to_db(now_ms, "now_ms")?)
        .bind(delivery_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Records failed attempt `attempts` of `delivery_id` with `error`.
    async fn failed(
        &self,
        delivery_id: &str,
        attempts: u32,
        error: &str,
        next_attempt_ms: u64,
        dead: bool,
    ) -> Result<(), StoreError> {
        let status = if dead {
            DeliveryStatus::Dead
        } else {
            DeliveryStatus::Pending
        };
        sqlx::query(
            "UPDATE alert_outbox SET status = $1, attempts = $2, last_error = $3, \
             next_attempt_ms = $4 WHERE delivery_id = $5",
        )
        .bind(status.as_str())
        .bind(i64::from(attempts))
        .bind(truncate(error))
        .bind(to_db(next_attempt_ms, "next_attempt_ms")?)
        .bind(delivery_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Returns delivery `delivery_id`.
    async fn delivery(&self, delivery_id: &str) -> Result<Option<DeliveryRecord>, StoreError> {
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM alert_outbox WHERE delivery_id = $1"
        )))
        .bind(delivery_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(decode).transpose()
    }

    /// Lists up to `limit` dead deliveries, oldest first.
    async fn dead(&self, limit: u64) -> Result<Vec<DeliveryRecord>, StoreError> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM alert_outbox WHERE status = 'DEAD' ORDER BY created_at_ms LIMIT $1"
        )))
        .bind(to_db(limit, "limit")?)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode).collect()
    }
}

impl AlertOutbox for SqlStore {
    /// Adds `record` unless it exists.
    fn enqueue<'a>(&'a self, record: &'a DeliveryRecord) -> StoreFuture<'a, bool> {
        Box::pin(self.enqueue_delivery(record))
    }

    /// Claims due deliveries at `now_ms` for `lease_ms`, up to `limit`.
    fn due(&self, now_ms: u64, limit: u64, lease_ms: u64) -> StoreFuture<'_, Vec<DeliveryRecord>> {
        Box::pin(self.claim_due(now_ms, limit, lease_ms, None))
    }

    /// Claims due deliveries on `channels` only.
    fn due_on<'a>(
        &'a self,
        now_ms: u64,
        limit: u64,
        lease_ms: u64,
        channels: &'a [&'a str],
    ) -> StoreFuture<'a, Vec<DeliveryRecord>> {
        Box::pin(self.claim_due(now_ms, limit, lease_ms, Some(channels)))
    }

    /// Marks `delivery_id` delivered at `now_ms` after `attempts`.
    fn mark_delivered<'a>(
        &'a self,
        delivery_id: &'a str,
        now_ms: u64,
        attempts: u32,
    ) -> StoreFuture<'a, ()> {
        Box::pin(self.delivered(delivery_id, now_ms, attempts))
    }

    /// Records failed attempt `attempts` of `delivery_id` with `error`.
    fn mark_failed<'a>(
        &'a self,
        delivery_id: &'a str,
        attempts: u32,
        error: &'a str,
        next_attempt_ms: u64,
        dead: bool,
    ) -> StoreFuture<'a, ()> {
        Box::pin(self.failed(delivery_id, attempts, error, next_attempt_ms, dead))
    }

    /// Returns delivery `delivery_id`.
    fn get<'a>(&'a self, delivery_id: &'a str) -> StoreFuture<'a, Option<DeliveryRecord>> {
        Box::pin(self.delivery(delivery_id))
    }

    /// Lists up to `limit` dead deliveries.
    fn dead_letters(&self, limit: u64) -> StoreFuture<'_, Vec<DeliveryRecord>> {
        Box::pin(self.dead(limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Builds a pending delivery `id` with idempotency key `key` created at `created_at_ms`.
    fn record(id: &str, key: &str, created_at_ms: u64) -> DeliveryRecord {
        DeliveryRecord {
            delivery_id: id.into(),
            idempotency_key: key.into(),
            tenant_id: "tenant-01".into(),
            channel: "WEBHOOK".into(),
            target: "https://example.test/hook".into(),
            payload: json!({"signal_id": "sig-1", "entry_price": "94790"}),
            status: DeliveryStatus::Pending,
            attempts: 0,
            next_attempt_ms: 0,
            last_error: None,
            created_at_ms,
            delivered_at_ms: None,
        }
    }

    /// Checks dedupe, leasing, retry, dead-lettering and delivery.
    #[tokio::test]
    async fn dedupes_leases_and_retries_deliveries() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        assert!(store.enqueue(&record("d1", "k1", 10)).await.unwrap());
        assert!(!store.enqueue(&record("d2", "k1", 11)).await.unwrap());
        assert!(!store.enqueue(&record("d1", "k9", 11)).await.unwrap());
        assert!(store.enqueue(&record("d3", "k3", 5)).await.unwrap());
        let due = store.due(100, 10, 1_000).await.unwrap();
        assert_eq!(
            due.iter()
                .map(|r| r.delivery_id.as_str())
                .collect::<Vec<_>>(),
            ["d3", "d1"]
        );
        assert!(store.due(500, 10, 1_000).await.unwrap().is_empty());
        assert!(store.enqueue(&record("d4", "k4", 6)).await.unwrap());
        assert!(
            store
                .due_on(1_200, 10, 1_000, &["EMAIL"])
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            store
                .due_on(1_200, 10, 1_000, &[])
                .await
                .unwrap()
                .is_empty()
        );
        let unclaimed = store.get("d4").await.unwrap().unwrap();
        assert_eq!(unclaimed.next_attempt_ms, 0);
        let claimed = store
            .due_on(1_200, 10, 1_000, &["UI", "WEBHOOK"])
            .await
            .unwrap();
        assert_eq!(claimed.len(), 3);
        let long = "x".repeat(3_000);
        store
            .mark_failed("d1", 1, &long, 2_000, false)
            .await
            .unwrap();
        let failed = store.get("d1").await.unwrap().unwrap();
        assert_eq!((failed.attempts, failed.next_attempt_ms), (1, 2_000));
        assert_eq!(failed.last_error.unwrap().len(), ERROR_LEN);
        store.mark_failed("d3", 8, "gone", 0, true).await.unwrap();
        assert_eq!(store.dead_letters(5).await.unwrap()[0].delivery_id, "d3");
        store.mark_delivered("d1", 3_000, 2).await.unwrap();
        let done = store.get("d1").await.unwrap().unwrap();
        assert_eq!(done.status, DeliveryStatus::Delivered);
        assert_eq!((done.delivered_at_ms, done.last_error), (Some(3_000), None));
        assert_eq!(
            done.payload,
            json!({"entry_price": "94790", "signal_id": "sig-1"})
        );
        assert!(store.get("missing").await.unwrap().is_none());
    }
}
