// SPDX-License-Identifier: MIT
//! Signal history with the semantics of the Python `SqlSignalRepository`.

use crate::{
    SignalStore, SqlStore, StoreError, StoreFuture,
    sql::{from_db, json_text, parse_json, to_db},
};
use serde_json::Value;
use sqlx::{AnyConnection, AssertSqlSafe, Row, any::AnyRow};

/// Columns of `signals` in insert order.
const COLUMNS: &str = "signal_id, tenant_id, dedupe_key, strategy_id, strategy_version_id, \
    instrument_id, kind, bar_close_ms, body_json";

/// One stored signal: the filter columns and its contract body.
#[derive(Clone, Debug, PartialEq)]
pub struct SignalRow {
    /// Signal identifier.
    pub signal_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Key unique per tenant that suppresses repeated signals.
    pub dedupe_key: String,
    /// Strategy or script that emitted the signal.
    pub strategy_id: String,
    /// Version of that strategy.
    pub strategy_version_id: String,
    /// Canonical instrument ID text.
    pub instrument_id: String,
    /// Contract signal kind such as `ENTRY_CONFIRMED`.
    pub kind: String,
    /// Close time of the bar that produced the signal, UTC epoch milliseconds.
    pub bar_close_ms: u64,
    /// Contract `Signal` object.
    pub body: Value,
}

impl SignalRow {
    /// Builds a row from a contract `Signal` object `body`, reading the
    /// filter columns from it.
    pub fn from_contract(body: Value) -> Result<Self, StoreError> {
        let text = |field: &str| {
            body.get(field)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| StoreError::Invalid(format!("signal body lacks {field}")))
        };
        Ok(Self {
            signal_id: text("signal_id")?,
            tenant_id: text("tenant_id")?,
            dedupe_key: text("dedupe_key")?,
            strategy_id: text("strategy_id")?,
            strategy_version_id: text("strategy_version_id")?,
            instrument_id: text("instrument_id")?,
            kind: text("kind")?,
            bar_close_ms: body
                .get("bar_close_ms")
                .and_then(Value::as_u64)
                .ok_or_else(|| StoreError::Invalid("signal body lacks bar_close_ms".into()))?,
            body,
        })
    }
}

/// Optional filters of a signal query.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SignalFilter {
    /// Only signals of this strategy.
    pub strategy_id: Option<String>,
    /// Only signals of these kinds; empty matches every kind.
    pub kinds: Vec<String>,
    /// Only signals of this instrument.
    pub instrument_id: Option<String>,
    /// Inclusive lower bound of the bar close time.
    pub from_ms: Option<u64>,
    /// Exclusive upper bound of the bar close time.
    pub to_ms: Option<u64>,
    /// Maximum rows returned.
    pub limit: u64,
}

/// Decodes a `signals` row.
fn decode(row: &AnyRow) -> Result<SignalRow, StoreError> {
    let body: String = row.try_get("body_json")?;
    Ok(SignalRow {
        signal_id: row.try_get("signal_id")?,
        tenant_id: row.try_get("tenant_id")?,
        dedupe_key: row.try_get("dedupe_key")?,
        strategy_id: row.try_get("strategy_id")?,
        strategy_version_id: row.try_get("strategy_version_id")?,
        instrument_id: row.try_get("instrument_id")?,
        kind: row.try_get("kind")?,
        bar_close_ms: from_db(row.try_get("bar_close_ms")?, "bar_close_ms")?,
        body: parse_json(&body, "body_json")?,
    })
}

/// Value bound to a dynamically built signal query.
enum Bind {
    /// A text parameter.
    Text(String),
    /// An integer parameter.
    Int(i64),
}

/// Inserts `signal` on `conn` unless its dedupe key or ID exists; returns
/// whether it was new. Joins the transaction open on `conn`, if any.
pub(crate) async fn insert_signal_on(
    conn: &mut AnyConnection,
    signal: &SignalRow,
) -> Result<bool, StoreError> {
    let result = sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO signals ({COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             ON CONFLICT DO NOTHING"
    )))
    .bind(signal.signal_id.as_str())
    .bind(signal.tenant_id.as_str())
    .bind(signal.dedupe_key.as_str())
    .bind(signal.strategy_id.as_str())
    .bind(signal.strategy_version_id.as_str())
    .bind(signal.instrument_id.as_str())
    .bind(signal.kind.as_str())
    .bind(to_db(signal.bar_close_ms, "bar_close_ms")?)
    .bind(json_text(&signal.body)?)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

impl SqlStore {
    /// Inserts `signal` unless its dedupe key or ID exists.
    async fn insert_signal(&self, signal: &SignalRow) -> Result<bool, StoreError> {
        let mut conn = self.pool.acquire().await?;
        insert_signal_on(&mut conn, signal).await
    }

    /// Returns signal `signal_id` of `tenant_id`.
    async fn signal_row(
        &self,
        tenant_id: &str,
        signal_id: &str,
    ) -> Result<Option<SignalRow>, StoreError> {
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM signals WHERE tenant_id = $1 AND signal_id = $2"
        )))
        .bind(tenant_id)
        .bind(signal_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(decode).transpose()
    }

    /// Lists signals of `tenant_id` matching `filter`.
    async fn query_signals(
        &self,
        tenant_id: &str,
        filter: &SignalFilter,
    ) -> Result<Vec<SignalRow>, StoreError> {
        let mut binds = vec![Bind::Text(tenant_id.to_owned())];
        let mut conditions = vec!["tenant_id = $1".to_owned()];
        let mut push = |condition: &str, value: Bind, binds: &mut Vec<Bind>| {
            binds.push(value);
            conditions.push(condition.replace('?', &format!("${}", binds.len())));
        };
        if let Some(strategy) = &filter.strategy_id {
            push("strategy_id = ?", Bind::Text(strategy.clone()), &mut binds);
        }
        if let Some(instrument) = &filter.instrument_id {
            push(
                "instrument_id = ?",
                Bind::Text(instrument.clone()),
                &mut binds,
            );
        }
        if let Some(from_ms) = filter.from_ms {
            push(
                "bar_close_ms >= ?",
                Bind::Int(to_db(from_ms, "from_ms")?),
                &mut binds,
            );
        }
        if let Some(to_ms) = filter.to_ms {
            push(
                "bar_close_ms < ?",
                Bind::Int(to_db(to_ms, "to_ms")?),
                &mut binds,
            );
        }
        if !filter.kinds.is_empty() {
            let first = binds.len() + 1;
            let marks: Vec<String> = (0..filter.kinds.len())
                .map(|i| format!("${}", first + i))
                .collect();
            binds.extend(filter.kinds.iter().cloned().map(Bind::Text));
            conditions.push(format!("kind IN ({})", marks.join(", ")));
        }
        binds.push(Bind::Int(to_db(filter.limit, "limit")?));
        let sql = format!(
            "SELECT {COLUMNS} FROM signals WHERE {} ORDER BY bar_close_ms DESC, signal_id LIMIT ${}",
            conditions.join(" AND "),
            binds.len()
        );
        let mut query = sqlx::query(AssertSqlSafe(sql.as_str()));
        for bind in binds {
            query = match bind {
                Bind::Text(text) => query.bind(text),
                Bind::Int(value) => query.bind(value),
            };
        }
        let rows = query.fetch_all(&self.pool).await?;
        rows.iter().map(decode).collect()
    }
}

impl SignalStore for SqlStore {
    /// Stores `signal` once per tenant and dedupe key.
    fn insert<'a>(&'a self, signal: &'a SignalRow) -> StoreFuture<'a, bool> {
        Box::pin(self.insert_signal(signal))
    }

    /// Returns signal `signal_id` of `tenant_id`.
    fn signal<'a>(
        &'a self,
        tenant_id: &'a str,
        signal_id: &'a str,
    ) -> StoreFuture<'a, Option<SignalRow>> {
        Box::pin(self.signal_row(tenant_id, signal_id))
    }

    /// Lists signals of `tenant_id` matching `filter`.
    fn query<'a>(
        &'a self,
        tenant_id: &'a str,
        filter: &'a SignalFilter,
    ) -> StoreFuture<'a, Vec<SignalRow>> {
        Box::pin(self.query_signals(tenant_id, filter))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Builds a signal `id` of `tenant` with `dedupe` key, `kind` and close `close_ms`.
    fn signal(id: &str, tenant: &str, dedupe: &str, kind: &str, close_ms: u64) -> SignalRow {
        SignalRow::from_contract(json!({
            "signal_id": id, "tenant_id": tenant, "dedupe_key": dedupe,
            "strategy_id": "ema", "strategy_version_id": "ema:v1",
            "instrument_id": "binance:perp:BTCUSDT", "kind": kind, "bar_close_ms": close_ms,
        }))
        .unwrap()
    }

    /// Checks dedupe per tenant, tenant isolation and filtered ordering.
    #[tokio::test]
    async fn dedupes_and_queries_signals() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        assert!(
            store
                .insert(&signal("s1", "t1", "k1", "ENTRY_CONFIRMED", 10))
                .await
                .unwrap()
        );
        assert!(
            !store
                .insert(&signal("s2", "t1", "k1", "ENTRY_CONFIRMED", 20))
                .await
                .unwrap()
        );
        assert!(
            store
                .insert(&signal("s3", "t2", "k1", "ENTRY_CONFIRMED", 20))
                .await
                .unwrap()
        );
        assert!(
            store
                .insert(&signal("s4", "t1", "k4", "POSITION_EXITED", 30))
                .await
                .unwrap()
        );
        assert!(
            !store
                .insert(&signal("s4", "t9", "k9", "POSITION_EXITED", 30))
                .await
                .unwrap()
        );
        assert!(store.signal("t2", "s1").await.unwrap().is_none());
        assert_eq!(
            store
                .signal("t1", "s1")
                .await
                .unwrap()
                .unwrap()
                .bar_close_ms,
            10
        );
        let all = SignalFilter {
            limit: 10,
            ..SignalFilter::default()
        };
        let ids: Vec<_> = store
            .query("t1", &all)
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.signal_id)
            .collect();
        assert_eq!(ids, ["s4", "s1"]);
        let entries = SignalFilter {
            kinds: vec!["ENTRY_CONFIRMED".into()],
            strategy_id: Some("ema".into()),
            from_ms: Some(5),
            to_ms: Some(30),
            limit: 10,
            ..SignalFilter::default()
        };
        let ids: Vec<_> = store
            .query("t1", &entries)
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.signal_id)
            .collect();
        assert_eq!(ids, ["s1"]);
    }
}
