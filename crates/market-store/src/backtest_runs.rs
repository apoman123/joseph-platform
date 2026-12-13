// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! History of persisted strategy backtests, the `backtest_runs` table
//! that the Python Market service's `joseph/scripts/runs.py` also reads
//! and writes (Market migration 7).
//!
//! A row keeps one opt-in-persisted run: the request shape, the resolved
//! settings and inputs, the Summary and the Strategy Report snapshot as
//! contract JSON. Rows are immutable; nothing updates them.

use crate::{SqlStore, StoreError, StoreFuture};
use sqlx::Row;

/// One stored backtest run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BacktestRunRow {
    /// Owning tenant.
    pub tenant_id: String,
    /// Run id (32 hex characters).
    pub run_id: String,
    /// Id of the script that was run.
    pub script_id: String,
    /// Script version, 0 for catalog scripts.
    pub version: i32,
    /// Script language, `python` or `pine`.
    pub language: String,
    /// Id of the instrument the run used.
    pub instrument_id: String,
    /// Timeframe of the run's candles.
    pub timeframe: String,
    /// First candle of the range in UTC epoch milliseconds, if bounded.
    pub from_ms: Option<i64>,
    /// Last candle of the range in UTC epoch milliseconds, if bounded.
    pub to_ms: Option<i64>,
    /// Resolved run settings as JSON text.
    pub settings_json: String,
    /// Resolved script inputs as JSON text.
    pub inputs_json: String,
    /// The run's Summary (metrics) as JSON text.
    pub summary_json: String,
    /// The Strategy Report snapshot as JSON text.
    pub report_json: String,
    /// Creation time in UTC epoch milliseconds.
    pub created_at_ms: i64,
}

/// Port of the persisted backtest runs.
pub trait BacktestRunStore: Send + Sync {
    /// Lists the runs of `tenant_id`, newest first (ties by id).
    fn runs<'a>(&'a self, tenant_id: &'a str) -> StoreFuture<'a, Vec<BacktestRunRow>>;

    /// Returns the run `run_id` of `tenant_id`.
    fn run<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
    ) -> StoreFuture<'a, Option<BacktestRunRow>>;

    /// Inserts `row`; returns whether it was inserted (ids are freshly
    /// generated, so a conflict means a caller bug).
    fn insert_run<'a>(&'a self, row: &'a BacktestRunRow) -> StoreFuture<'a, bool>;

    /// Deletes run `run_id` of `tenant_id`; returns whether it existed.
    fn delete_run<'a>(&'a self, tenant_id: &'a str, run_id: &'a str) -> StoreFuture<'a, bool>;
}

/// Reads one stored run row.
fn run_row(row: &sqlx::any::AnyRow) -> Result<BacktestRunRow, StoreError> {
    Ok(BacktestRunRow {
        tenant_id: row.try_get(0)?,
        run_id: row.try_get(1)?,
        script_id: row.try_get(2)?,
        version: row.try_get(3)?,
        language: row.try_get(4)?,
        instrument_id: row.try_get(5)?,
        timeframe: row.try_get(6)?,
        from_ms: row.try_get(7)?,
        to_ms: row.try_get(8)?,
        settings_json: row.try_get(9)?,
        inputs_json: row.try_get(10)?,
        summary_json: row.try_get(11)?,
        report_json: row.try_get(12)?,
        created_at_ms: row.try_get(13)?,
    })
}

/// Lists a tenant's runs, newest first.
const RUNS_SQL: &str = "SELECT tenant_id, run_id, script_id, version, language, instrument_id, \
                        timeframe, from_ms, to_ms, settings_json, inputs_json, \
                        summary_json, report_json, created_at_ms FROM backtest_runs \
                        WHERE tenant_id = $1 ORDER BY created_at_ms DESC, run_id DESC";

/// Reads one run by id.
const RUN_SQL: &str = "SELECT tenant_id, run_id, script_id, version, language, instrument_id, \
                       timeframe, from_ms, to_ms, settings_json, inputs_json, \
                       summary_json, report_json, created_at_ms FROM backtest_runs \
                       WHERE tenant_id = $1 AND run_id = $2";

impl SqlStore {
    /// See [`BacktestRunStore::runs`].
    async fn select_runs(&self, tenant_id: &str) -> Result<Vec<BacktestRunRow>, StoreError> {
        let rows = sqlx::query(RUNS_SQL)
            .bind(tenant_id)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(run_row).collect()
    }

    /// See [`BacktestRunStore::run`].
    async fn select_run(
        &self,
        tenant_id: &str,
        run_id: &str,
    ) -> Result<Option<BacktestRunRow>, StoreError> {
        let row = sqlx::query(RUN_SQL)
            .bind(tenant_id)
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(run_row).transpose()
    }

    /// See [`BacktestRunStore::insert_run`].
    async fn add_run(&self, row: &BacktestRunRow) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "INSERT INTO backtest_runs (tenant_id, run_id, script_id, version, language, \
             instrument_id, timeframe, from_ms, to_ms, settings_json, inputs_json, \
             summary_json, report_json, created_at_ms) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
        )
        .bind(row.tenant_id.as_str())
        .bind(row.run_id.as_str())
        .bind(row.script_id.as_str())
        .bind(row.version)
        .bind(row.language.as_str())
        .bind(row.instrument_id.as_str())
        .bind(row.timeframe.as_str())
        .bind(row.from_ms)
        .bind(row.to_ms)
        .bind(row.settings_json.as_str())
        .bind(row.inputs_json.as_str())
        .bind(row.summary_json.as_str())
        .bind(row.report_json.as_str())
        .bind(row.created_at_ms)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// See [`BacktestRunStore::delete_run`].
    async fn remove_run(&self, tenant_id: &str, run_id: &str) -> Result<bool, StoreError> {
        let result = sqlx::query("DELETE FROM backtest_runs WHERE tenant_id = $1 AND run_id = $2")
            .bind(tenant_id)
            .bind(run_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }
}

impl BacktestRunStore for SqlStore {
    fn runs<'a>(&'a self, tenant_id: &'a str) -> StoreFuture<'a, Vec<BacktestRunRow>> {
        Box::pin(self.select_runs(tenant_id))
    }

    fn run<'a>(
        &'a self,
        tenant_id: &'a str,
        run_id: &'a str,
    ) -> StoreFuture<'a, Option<BacktestRunRow>> {
        Box::pin(self.select_run(tenant_id, run_id))
    }

    fn insert_run<'a>(&'a self, row: &'a BacktestRunRow) -> StoreFuture<'a, bool> {
        Box::pin(self.add_run(row))
    }

    fn delete_run<'a>(&'a self, tenant_id: &'a str, run_id: &'a str) -> StoreFuture<'a, bool> {
        Box::pin(self.remove_run(tenant_id, run_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a run row for tenant `tenant` with id `id` at `created`.
    fn row(tenant: &str, id: &str, created: i64) -> BacktestRunRow {
        BacktestRunRow {
            tenant_id: tenant.into(),
            run_id: id.into(),
            script_id: "strategy:demo".into(),
            version: 3,
            language: "python".into(),
            instrument_id: "parity:perp:MAIN".into(),
            timeframe: "1h".into(),
            from_ms: None,
            to_ms: None,
            settings_json: "{\"initial_equity\":10000.0}".into(),
            inputs_json: "{}".into(),
            summary_json: "{\"net_profit\":1.0}".into(),
            report_json: "{\"strategy\":\"demo\"}".into(),
            created_at_ms: created,
        }
    }

    /// Inserts, lists newest first, reads one and deletes per tenant.
    #[tokio::test]
    async fn stores_runs_per_tenant_newest_first() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        assert!(store.insert_run(&row("t1", "run_b", 10)).await.unwrap());
        assert!(store.insert_run(&row("t1", "run_a", 20)).await.unwrap());
        assert!(store.insert_run(&row("t2", "run_c", 30)).await.unwrap());
        let listed = store.runs("t1").await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].run_id, "run_a");
        assert_eq!(listed[1].run_id, "run_b");
        assert_eq!(store.runs("t2").await.unwrap().len(), 1);
        let one = store.run("t1", "run_a").await.unwrap().unwrap();
        assert_eq!(one.script_id, "strategy:demo");
        assert_eq!(one.version, 3);
        assert!(store.run("t1", "run_z").await.unwrap().is_none());
        assert!(store.delete_run("t1", "run_a").await.unwrap());
        assert!(!store.delete_run("t1", "run_a").await.unwrap());
        assert_eq!(store.runs("t1").await.unwrap().len(), 1);
    }
}
