// SPDX-License-Identifier: MIT
//! Python-compatible archive of recorded trades.
//!
//! Mirrors `joseph.market_data.adapters.trade_archive_sql`: complete 1s
//! aggregates keyed by instrument and start in `trade_seconds`, per-minute
//! roll-ups of their base and taker-buy volume in `trade_minutes`, and the
//! whole-second coverage intervals in `trade_coverage`. Decimals are written
//! in the Python `format_decimal` form (no trailing zeros, no exponent), so
//! rows match those the Python service writes. Writes run in one transaction
//! so coverage never claims seconds whose aggregates are missing.

use crate::{
    Instrument, Span, SqlStore, StoreError, StoreFuture,
    spans::merge_spans,
    sql::{decimal, decimal_opt, from_db, from_db_opt, to_db},
};
use joseph_contracts::{Candle, FeedState, Source, Timeframe};
use rust_decimal::Decimal;
use sqlx::{Any, AnyConnection, AssertSqlSafe, Row, any::AnyRow, query::Query};
use std::{collections::BTreeMap, collections::BTreeSet, str::FromStr};

/// Width of one recorded second in milliseconds.
const SECOND_MS: u64 = 1_000;
/// Width of one roll-up minute in milliseconds.
const MINUTE_MS: u64 = 60_000;
/// Rows per delete/insert statement, bounding each `IN` list, as in Python.
const CHUNK: usize = 400;
/// Longest stored source label; longer labels are cut, as in Python.
const SOURCE_LEN: usize = 64;

/// One recorded complete one-second trade aggregate of an instrument.
#[derive(Clone, Debug, PartialEq)]
pub struct TradeSecond {
    /// Inclusive UTC start in epoch milliseconds.
    pub start_ms: u64,
    /// Opening price.
    pub open: Decimal,
    /// Highest price.
    pub high: Decimal,
    /// Lowest price.
    pub low: Decimal,
    /// Closing price.
    pub close: Decimal,
    /// Volume in the base asset.
    pub base_volume: Decimal,
    /// Optional turnover in the quote asset.
    pub quote_turnover: Option<Decimal>,
    /// Optional taker-buy volume in the base asset.
    pub taker_buy_base_volume: Option<Decimal>,
    /// Optional number of trades.
    pub trade_count: Option<u64>,
    /// Optional exchange event time in UTC epoch milliseconds.
    pub event_ts_ms: Option<u64>,
    /// Free-form provenance label written by the recorder, such as `hyperliquid.trades`.
    pub source: String,
    /// Local receipt time in UTC epoch milliseconds.
    pub received_at_ms: u64,
}

impl TradeSecond {
    /// Returns the aggregate as a final, live one-second contract candle of
    /// `instrument` on the UTC grid. Fails when the source label is not a
    /// contract label.
    pub fn to_candle(&self, instrument: &Instrument) -> Result<Candle, StoreError> {
        let source = Source::from_str(&self.source).map_err(|_| {
            StoreError::Invalid(format!("source {:?} is not a contract label", self.source))
        })?;
        Ok(Candle {
            instrument_id: instrument.clone(),
            timeframe: Timeframe::Second,
            start_ms: self.start_ms,
            end_ms: self.start_ms.saturating_add(SECOND_MS),
            open: self.open,
            high: self.high,
            low: self.low,
            close: self.close,
            base_volume: self.base_volume,
            quote_turnover: self.quote_turnover,
            trade_count: self.trade_count,
            taker_buy_base_volume: self.taker_buy_base_volume,
            taker_buy_method: None,
            is_final: true,
            revision: 0,
            source,
            feed_state: FeedState::Live,
            received_at_ms: self.received_at_ms,
            event_ts_ms: self.event_ts_ms,
        })
    }
}

/// Recorded trade totals of one minute, an archive roll-up.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MinuteFlow {
    /// Minute start, epoch milliseconds.
    pub start_ms: u64,
    /// Recorded base volume.
    pub base_volume: Decimal,
    /// Recorded buyer-aggressor volume, None when a trade of the minute had
    /// no published side.
    pub taker_buy_base_volume: Option<Decimal>,
}

/// Python-compatible archive of recorded trades: complete 1s aggregates,
/// their per-minute roll-ups and whole-second coverage.
pub trait TradeArchive: Send + Sync {
    /// Stores final `seconds` of `instrument` and unites `covered` with the
    /// stored coverage, recomputing the minute roll-ups they touch, in one
    /// transaction.
    fn put<'a>(
        &'a self,
        instrument: &'a Instrument,
        seconds: &'a [TradeSecond],
        covered: &'a [Span],
    ) -> StoreFuture<'a, ()>;

    /// Returns stored 1s aggregates of `instrument` starting in
    /// `[start_ms, end_ms)`, ascending.
    fn seconds<'a>(
        &'a self,
        instrument: &'a Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> StoreFuture<'a, Vec<TradeSecond>>;

    /// Returns the newest stored 1s aggregate of `instrument` starting before
    /// `before_ms`, if any.
    fn previous<'a>(
        &'a self,
        instrument: &'a Instrument,
        before_ms: u64,
    ) -> StoreFuture<'a, Option<TradeSecond>>;

    /// Returns coverage intervals of `instrument` overlapping
    /// `[start_ms, end_ms)`, disjoint ascending and not clipped to the range.
    fn coverage<'a>(
        &'a self,
        instrument: &'a Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> StoreFuture<'a, Vec<Span>>;

    /// Returns per-minute roll-ups of `instrument` for minutes starting in
    /// `[start_ms, end_ms)`, ascending.
    fn minute_flows<'a>(
        &'a self,
        instrument: &'a Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> StoreFuture<'a, Vec<MinuteFlow>>;

    /// Returns the exclusive end of the newest coverage interval of
    /// `instrument`, or None without coverage.
    fn covered_until<'a>(&'a self, instrument: &'a Instrument) -> StoreFuture<'a, Option<u64>>;

    /// Lists instruments with recorded coverage, sorted by canonical id.
    fn instruments(&self) -> StoreFuture<'_, Vec<Instrument>>;

    /// Deletes aggregates and coverage before `before_ms`, cutting coverage
    /// that straddles the cut-off. Returns the number of 1s aggregates
    /// deleted.
    fn prune(&self, before_ms: u64) -> StoreFuture<'_, u64>;
}

/// Formats `value` like Python's `decimals.format_decimal`.
fn python_decimal(value: Decimal) -> String {
    if value.is_zero() {
        return "0".into();
    }
    value.normalize().to_string()
}

/// Decodes a `trade_seconds` row.
fn decode(row: &AnyRow) -> Result<TradeSecond, StoreError> {
    let text = |name: &str| row.try_get::<String, _>(name).map_err(StoreError::from);
    Ok(TradeSecond {
        start_ms: from_db(row.try_get("start_ms")?, "start_ms")?,
        open: decimal(&text("open")?, "open")?,
        high: decimal(&text("high")?, "high")?,
        low: decimal(&text("low")?, "low")?,
        close: decimal(&text("close")?, "close")?,
        base_volume: decimal(&text("base_volume")?, "base_volume")?,
        quote_turnover: decimal_opt(row.try_get("quote_turnover")?, "quote_turnover")?,
        taker_buy_base_volume: decimal_opt(
            row.try_get("taker_buy_base_volume")?,
            "taker_buy_base_volume",
        )?,
        trade_count: from_db_opt(row.try_get("trade_count")?, "trade_count")?,
        event_ts_ms: from_db_opt(row.try_get("event_ts_ms")?, "event_ts_ms")?,
        source: text("source")?,
        received_at_ms: from_db(row.try_get("received_at_ms")?, "received_at_ms")?,
    })
}

/// Returns the `$2, $3, ...` placeholders of `count` values bound after the
/// `$1` instrument key of an `IN` clause.
fn in_placeholders(count: usize) -> String {
    let mut out = String::new();
    for index in 2..count + 2 {
        if index > 2 {
            out.push_str(", ");
        }
        out.push('$');
        out.push_str(&index.to_string());
    }
    out
}

/// Recomputes the minute roll-ups touched by `seconds`, inside the caller's
/// transaction, mirroring Python's `_roll_up`.
async fn roll_up(
    conn: &mut AnyConnection,
    key: &str,
    seconds: &[TradeSecond],
) -> Result<(), StoreError> {
    let mut minutes: Vec<u64> = seconds
        .iter()
        .map(|second| second.start_ms - second.start_ms % MINUTE_MS)
        .collect();
    minutes.sort_unstable();
    minutes.dedup();
    let (Some(first), Some(last)) = (minutes.first(), minutes.last()) else {
        return Ok(());
    };
    let low = *first;
    let high = last.saturating_add(MINUTE_MS);
    let rows = sqlx::query(
        "SELECT start_ms, base_volume, taker_buy_base_volume FROM trade_seconds \
         WHERE instrument_id = $1 AND start_ms >= $2 AND start_ms < $3",
    )
    .bind(key)
    .bind(to_db(low, "start_ms")?)
    .bind(to_db(high, "start_ms")?)
    .fetch_all(&mut *conn)
    .await?;
    let wanted: BTreeSet<u64> = minutes.iter().copied().collect();
    let mut volumes: BTreeMap<u64, Decimal> = BTreeMap::new();
    let mut takers: BTreeMap<u64, Option<Decimal>> = BTreeMap::new();
    for row in &rows {
        let start = from_db(row.try_get("start_ms")?, "start_ms")?;
        let minute = start - start % MINUTE_MS;
        if !wanted.contains(&minute) {
            continue;
        }
        let volume = decimal(
            &row.try_get::<String, _>("base_volume")
                .map_err(StoreError::from)?,
            "base_volume",
        )?;
        *volumes.entry(minute).or_insert(Decimal::ZERO) += volume;
        let taker = decimal_opt(
            row.try_get("taker_buy_base_volume")?,
            "taker_buy_base_volume",
        )?;
        let held = match takers.get(&minute) {
            Some(stored) => *stored,
            None => Some(Decimal::ZERO),
        };
        takers.insert(
            minute,
            match (held, taker) {
                (Some(held), Some(taker)) => Some(held + taker),
                _ => None,
            },
        );
    }
    for chunk in minutes.chunks(CHUNK) {
        let sql = format!(
            "DELETE FROM trade_minutes WHERE instrument_id = $1 AND start_ms IN ({})",
            in_placeholders(chunk.len())
        );
        let mut query: Query<'_, Any, sqlx::any::AnyArguments> =
            sqlx::query(AssertSqlSafe(sql.as_str())).bind(key);
        for minute in chunk {
            query = query.bind(to_db(*minute, "start_ms")?);
        }
        query.execute(&mut *conn).await?;
        for minute in chunk {
            let base = volumes.get(minute).copied().unwrap_or(Decimal::ZERO);
            let taker = takers.get(minute).copied().flatten();
            sqlx::query(
                "INSERT INTO trade_minutes (instrument_id, start_ms, base_volume, \
                 taker_buy_base_volume) VALUES ($1, $2, $3, $4)",
            )
            .bind(key)
            .bind(to_db(*minute, "start_ms")?)
            .bind(python_decimal(base))
            .bind(taker.map(python_decimal))
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

/// Unites `covered` with the stored coverage intervals of `key` that it
/// touches, inside the caller's transaction, mirroring Python's
/// `_merge_coverage`.
async fn merge_coverage(
    conn: &mut AnyConnection,
    key: &str,
    covered: &[Span],
) -> Result<(), StoreError> {
    let fresh = merge_spans(covered.iter().copied());
    let (Some(first), Some(last)) = (fresh.first(), fresh.last()) else {
        return Ok(());
    };
    let rows = sqlx::query(
        "SELECT from_ms, to_ms FROM trade_coverage WHERE instrument_id = $1 \
         AND to_ms >= $2 AND from_ms <= $3",
    )
    .bind(key)
    .bind(to_db(first.from_ms, "from_ms")?)
    .bind(to_db(last.to_ms, "to_ms")?)
    .fetch_all(&mut *conn)
    .await?;
    let mut touching = Vec::with_capacity(rows.len());
    for row in &rows {
        touching.push(Span::new(
            from_db(row.try_get("from_ms")?, "from_ms")?,
            from_db(row.try_get("to_ms")?, "to_ms")?,
        ));
    }
    let merged = merge_spans(fresh.iter().copied().chain(touching.iter().copied()));
    for span in &touching {
        sqlx::query("DELETE FROM trade_coverage WHERE instrument_id = $1 AND from_ms = $2")
            .bind(key)
            .bind(to_db(span.from_ms, "from_ms")?)
            .execute(&mut *conn)
            .await?;
    }
    for span in merged {
        sqlx::query(
            "INSERT INTO trade_coverage (instrument_id, from_ms, to_ms) VALUES ($1, $2, $3)",
        )
        .bind(key)
        .bind(to_db(span.from_ms, "from_ms")?)
        .bind(to_db(span.to_ms, "to_ms")?)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

impl SqlStore {
    /// Stores `seconds` and `covered` of `instrument` atomically, mirroring
    /// Python's `put`.
    async fn put_trades(
        &self,
        instrument: &Instrument,
        seconds: &[TradeSecond],
        covered: &[Span],
    ) -> Result<(), StoreError> {
        let key = instrument.to_string();
        let mut tx = self.pool.begin().await?;
        for chunk in seconds.chunks(CHUNK) {
            let sql = format!(
                "DELETE FROM trade_seconds WHERE instrument_id = $1 AND start_ms IN ({})",
                in_placeholders(chunk.len())
            );
            let mut query: Query<'_, Any, sqlx::any::AnyArguments> =
                sqlx::query(AssertSqlSafe(sql.as_str())).bind(key.as_str());
            for second in chunk {
                query = query.bind(to_db(second.start_ms, "start_ms")?);
            }
            query.execute(&mut *tx).await?;
            for second in chunk {
                let source: String = second.source.chars().take(SOURCE_LEN).collect();
                sqlx::query(
                    "INSERT INTO trade_seconds (instrument_id, start_ms, open, high, low, \
                     close, base_volume, quote_turnover, taker_buy_base_volume, trade_count, \
                     event_ts_ms, source, received_at_ms) VALUES ($1, $2, $3, $4, $5, $6, $7, \
                     $8, $9, $10, $11, $12, $13)",
                )
                .bind(key.as_str())
                .bind(to_db(second.start_ms, "start_ms")?)
                .bind(python_decimal(second.open))
                .bind(python_decimal(second.high))
                .bind(python_decimal(second.low))
                .bind(python_decimal(second.close))
                .bind(python_decimal(second.base_volume))
                .bind(second.quote_turnover.map(python_decimal))
                .bind(second.taker_buy_base_volume.map(python_decimal))
                .bind(
                    second
                        .trade_count
                        .map(|count| to_db(count, "trade_count"))
                        .transpose()?,
                )
                .bind(
                    second
                        .event_ts_ms
                        .map(|ts| to_db(ts, "event_ts_ms"))
                        .transpose()?,
                )
                .bind(source)
                .bind(to_db(second.received_at_ms, "received_at_ms")?)
                .execute(&mut *tx)
                .await?;
            }
        }
        if !seconds.is_empty() {
            roll_up(&mut tx, &key, seconds).await?;
        }
        if !covered.is_empty() {
            merge_coverage(&mut tx, &key, covered).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Returns stored 1s aggregates of `instrument` starting in
    /// `[start_ms, end_ms)`, ascending.
    async fn trade_seconds(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<Vec<TradeSecond>, StoreError> {
        let rows = sqlx::query(
            "SELECT start_ms, open, high, low, close, base_volume, quote_turnover, \
             taker_buy_base_volume, trade_count, event_ts_ms, source, received_at_ms \
             FROM trade_seconds WHERE instrument_id = $1 AND start_ms >= $2 AND start_ms < $3 \
             ORDER BY start_ms",
        )
        .bind(instrument.to_string())
        .bind(to_db(start_ms, "start_ms")?)
        .bind(to_db(end_ms, "end_ms")?)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode).collect()
    }

    /// Returns the newest stored 1s aggregate of `instrument` starting before
    /// `before_ms`, if any.
    async fn trade_previous(
        &self,
        instrument: &Instrument,
        before_ms: u64,
    ) -> Result<Option<TradeSecond>, StoreError> {
        let row = sqlx::query(
            "SELECT start_ms, open, high, low, close, base_volume, quote_turnover, \
             taker_buy_base_volume, trade_count, event_ts_ms, source, received_at_ms \
             FROM trade_seconds WHERE instrument_id = $1 AND start_ms < $2 \
             ORDER BY start_ms DESC LIMIT 1",
        )
        .bind(instrument.to_string())
        .bind(to_db(before_ms, "before_ms")?)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(decode).transpose()
    }

    /// Returns coverage intervals of `instrument` overlapping
    /// `[start_ms, end_ms)`, not clipped to the range.
    async fn trade_coverage(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<Vec<Span>, StoreError> {
        let rows = sqlx::query(
            "SELECT from_ms, to_ms FROM trade_coverage WHERE instrument_id = $1 \
             AND to_ms > $2 AND from_ms < $3 ORDER BY from_ms",
        )
        .bind(instrument.to_string())
        .bind(to_db(start_ms, "start_ms")?)
        .bind(to_db(end_ms, "end_ms")?)
        .fetch_all(&self.pool)
        .await?;
        let mut spans = Vec::with_capacity(rows.len());
        for row in &rows {
            spans.push(Span::new(
                from_db(row.try_get("from_ms")?, "from_ms")?,
                from_db(row.try_get("to_ms")?, "to_ms")?,
            ));
        }
        Ok(spans)
    }

    /// Returns per-minute roll-ups of `instrument` for minutes starting in
    /// `[start_ms, end_ms)`, ascending.
    async fn trade_minute_flows(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<Vec<MinuteFlow>, StoreError> {
        let rows = sqlx::query(
            "SELECT start_ms, base_volume, taker_buy_base_volume FROM trade_minutes \
             WHERE instrument_id = $1 AND start_ms >= $2 AND start_ms < $3 ORDER BY start_ms",
        )
        .bind(instrument.to_string())
        .bind(to_db(start_ms, "start_ms")?)
        .bind(to_db(end_ms, "end_ms")?)
        .fetch_all(&self.pool)
        .await?;
        let mut flows = Vec::with_capacity(rows.len());
        for row in &rows {
            flows.push(MinuteFlow {
                start_ms: from_db(row.try_get("start_ms")?, "start_ms")?,
                base_volume: decimal(
                    &row.try_get::<String, _>("base_volume")
                        .map_err(StoreError::from)?,
                    "base_volume",
                )?,
                taker_buy_base_volume: decimal_opt(
                    row.try_get("taker_buy_base_volume")?,
                    "taker_buy_base_volume",
                )?,
            });
        }
        Ok(flows)
    }

    /// Returns the exclusive end of the newest coverage interval of
    /// `instrument`, or None without coverage.
    async fn trade_covered_until(
        &self,
        instrument: &Instrument,
    ) -> Result<Option<u64>, StoreError> {
        let row = sqlx::query(
            "SELECT MAX(to_ms) AS covered_until FROM trade_coverage WHERE instrument_id = $1",
        )
        .bind(instrument.to_string())
        .fetch_optional(&self.pool)
        .await?;
        let value: Option<i64> = match row.as_ref() {
            Some(row) => row.try_get("covered_until")?,
            None => None,
        };
        match value {
            Some(value) => Ok(Some(from_db(value, "to_ms")?)),
            None => Ok(None),
        }
    }

    /// Lists instruments with recorded coverage, sorted by canonical id.
    async fn trade_instruments(&self) -> Result<Vec<Instrument>, StoreError> {
        let rows = sqlx::query("SELECT DISTINCT instrument_id FROM trade_coverage")
            .fetch_all(&self.pool)
            .await?;
        let mut ids: Vec<String> = Vec::with_capacity(rows.len());
        for row in &rows {
            ids.push(
                row.try_get::<String, _>("instrument_id")
                    .map_err(StoreError::from)?,
            );
        }
        ids.sort_unstable();
        let mut instruments = Vec::with_capacity(ids.len());
        for id in ids {
            instruments.push(id.parse().map_err(|_| {
                StoreError::Corrupt(format!("stored instrument_id {id:?} is not canonical"))
            })?);
        }
        Ok(instruments)
    }

    /// Deletes aggregates and coverage before `before_ms`, cutting coverage
    /// that straddles the cut-off, mirroring Python's `prune`.
    async fn prune_trades(&self, before_ms: u64) -> Result<u64, StoreError> {
        let before = to_db(before_ms, "before_ms")?;
        let minute_cut = to_db(before_ms.saturating_sub(MINUTE_MS), "start_ms")?;
        let mut tx = self.pool.begin().await?;
        let deleted = sqlx::query("DELETE FROM trade_seconds WHERE start_ms < $1")
            .bind(before)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        sqlx::query("DELETE FROM trade_minutes WHERE start_ms <= $1")
            .bind(minute_cut)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM trade_coverage WHERE to_ms <= $1")
            .bind(before)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE trade_coverage SET from_ms = $1 WHERE from_ms < $1")
            .bind(before)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(deleted)
    }
}

impl TradeArchive for SqlStore {
    /// Stores `seconds` and `covered` of `instrument`.
    fn put<'a>(
        &'a self,
        instrument: &'a Instrument,
        seconds: &'a [TradeSecond],
        covered: &'a [Span],
    ) -> StoreFuture<'a, ()> {
        Box::pin(self.put_trades(instrument, seconds, covered))
    }

    /// Returns stored 1s aggregates of `instrument` starting in
    /// `[start_ms, end_ms)`, ascending.
    fn seconds<'a>(
        &'a self,
        instrument: &'a Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> StoreFuture<'a, Vec<TradeSecond>> {
        Box::pin(self.trade_seconds(instrument, start_ms, end_ms))
    }

    /// Returns the newest stored 1s aggregate of `instrument` starting before
    /// `before_ms`, if any.
    fn previous<'a>(
        &'a self,
        instrument: &'a Instrument,
        before_ms: u64,
    ) -> StoreFuture<'a, Option<TradeSecond>> {
        Box::pin(self.trade_previous(instrument, before_ms))
    }

    /// Returns coverage intervals of `instrument` overlapping
    /// `[start_ms, end_ms)`, not clipped to the range.
    fn coverage<'a>(
        &'a self,
        instrument: &'a Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> StoreFuture<'a, Vec<Span>> {
        Box::pin(self.trade_coverage(instrument, start_ms, end_ms))
    }

    /// Returns per-minute roll-ups of `instrument` for minutes starting in
    /// `[start_ms, end_ms)`, ascending.
    fn minute_flows<'a>(
        &'a self,
        instrument: &'a Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> StoreFuture<'a, Vec<MinuteFlow>> {
        Box::pin(self.trade_minute_flows(instrument, start_ms, end_ms))
    }

    /// Returns the exclusive end of the newest coverage interval of
    /// `instrument`, or None without coverage.
    fn covered_until<'a>(&'a self, instrument: &'a Instrument) -> StoreFuture<'a, Option<u64>> {
        Box::pin(self.trade_covered_until(instrument))
    }

    /// Lists instruments with recorded coverage, sorted by canonical id.
    fn instruments(&self) -> StoreFuture<'_, Vec<Instrument>> {
        Box::pin(self.trade_instruments())
    }

    /// Deletes aggregates and coverage before `before_ms`.
    fn prune(&self, before_ms: u64) -> StoreFuture<'_, u64> {
        Box::pin(self.prune_trades(before_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A minute boundary (2026-11-22), as the Python spec pins it.
    const T0: u64 = 1_795_349_040_000;

    /// Counter that keeps restart-test database paths unique in the process.
    static NEXT_RESTART_DB: AtomicU64 = AtomicU64::new(0);

    /// Parses a decimal string.
    fn dec(value: &str) -> Decimal {
        value.parse().unwrap()
    }

    /// Builds a recorded 1s aggregate like the Python spec's `_second`.
    fn second(start_ms: u64, price: &str, qty: &str, taker: Option<&str>) -> TradeSecond {
        let price = dec(price);
        let qty = dec(qty);
        TradeSecond {
            start_ms,
            open: price,
            high: price + Decimal::ONE,
            low: price - Decimal::ONE,
            close: price,
            base_volume: qty,
            quote_turnover: Some(price * qty),
            taker_buy_base_volume: taker.map(dec),
            trade_count: taker.map(|_| 2),
            event_ts_ms: Some(start_ms + 10),
            source: "hyperliquid.trades".into(),
            received_at_ms: start_ms + 1_500,
        }
    }

    /// Opens a migrated in-memory store.
    async fn store() -> SqlStore {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        store
    }

    /// Checks aggregates, coverage, roll-ups and unknown ids read back the way
    /// the Python `test_put_and_read_back` expects.
    #[tokio::test]
    async fn puts_and_reads_back_like_python() {
        let store = store().await;
        let id: Instrument = "hyperliquid:perp:BTC".parse().unwrap();
        let other: Instrument = "binance:perp:BTCUSDT".parse().unwrap();
        let rows = vec![
            second(T0, "10", "1", Some("1")),
            second(T0 + 2_000, "11", "0.5", None),
        ];
        store
            .put(&id, &rows, &[Span::new(T0, T0 + 3_000)])
            .await
            .unwrap();
        store
            .put(
                &other,
                &[second(T0, "10", "1", Some("1"))],
                &[Span::new(T0, T0 + 1_000)],
            )
            .await
            .unwrap();
        assert_eq!(store.seconds(&id, T0, T0 + 3_000).await.unwrap(), rows);
        assert_eq!(
            store.seconds(&id, T0 + 1, T0 + 3_000).await.unwrap(),
            rows[1..]
        );
        assert_eq!(
            store.previous(&id, T0 + 2_000).await.unwrap(),
            Some(rows[0].clone())
        );
        assert_eq!(store.previous(&id, T0).await.unwrap(), None);
        assert_eq!(
            store.coverage(&id, T0, T0 + 1).await.unwrap(),
            vec![Span::new(T0, T0 + 3_000)]
        );
        assert_eq!(
            store.coverage(&id, T0 + 3_000, T0 + 9_000).await.unwrap(),
            Vec::<Span>::new()
        );
        assert_eq!(store.covered_until(&id).await.unwrap(), Some(T0 + 3_000));
        assert_eq!(
            store.minute_flows(&id, T0, T0 + 60_000).await.unwrap(),
            vec![MinuteFlow {
                start_ms: T0,
                base_volume: dec("1.5"),
                taker_buy_base_volume: None,
            }]
        );
        let mut ids: Vec<String> = store
            .instruments()
            .await
            .unwrap()
            .into_iter()
            .map(|instrument| instrument.to_string())
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            [
                "binance:perp:BTCUSDT".to_owned(),
                "hyperliquid:perp:BTC".to_owned()
            ]
        );
        let unknown: Instrument = "lighter:perp:ETH".parse().unwrap();
        assert!(store.seconds(&unknown, 0, T0).await.unwrap().is_empty());
        assert_eq!(store.previous(&unknown, T0).await.unwrap(), None);
        assert!(store.coverage(&unknown, 0, T0).await.unwrap().is_empty());
        assert_eq!(store.covered_until(&unknown).await.unwrap(), None);
        let candle = rows[1].to_candle(&id).unwrap();
        assert_eq!(candle.timeframe, Timeframe::Second);
        assert_eq!((candle.end_ms, candle.is_final), (T0 + 3_000, true));
    }

    /// Checks an upsert replaces a second, coverage merges across gaps and the
    /// minute roll-up recomputes, as the Python upsert test expects.
    #[tokio::test]
    async fn upserts_merge_coverage_and_recompute_rollups() {
        let store = store().await;
        let id: Instrument = "hyperliquid:perp:BTC".parse().unwrap();
        store
            .put(
                &id,
                &[second(T0, "10", "1", Some("1"))],
                &[Span::new(T0, T0 + 1_000)],
            )
            .await
            .unwrap();
        store
            .put(&id, &[], &[Span::new(T0 + 5_000, T0 + 6_000)])
            .await
            .unwrap();
        store
            .put(
                &id,
                &[
                    second(T0, "12", "3", Some("2")),
                    second(T0 + 1_000, "10", "1", Some("1")),
                ],
                &[Span::new(T0 + 1_000, T0 + 2_000)],
            )
            .await
            .unwrap();
        assert_eq!(
            store.coverage(&id, 0, T0 + 10_000).await.unwrap(),
            vec![Span::new(T0, T0 + 2_000), Span::new(T0 + 5_000, T0 + 6_000)]
        );
        assert_eq!(
            store.seconds(&id, T0, T0 + 1).await.unwrap()[0].close,
            dec("12")
        );
        store
            .put(&id, &[], &[Span::new(T0 + 2_000, T0 + 5_000)])
            .await
            .unwrap();
        assert_eq!(
            store.coverage(&id, 0, T0 + 10_000).await.unwrap(),
            vec![Span::new(T0, T0 + 6_000)]
        );
        assert_eq!(
            store.minute_flows(&id, T0, T0 + 60_000).await.unwrap(),
            vec![MinuteFlow {
                start_ms: T0,
                base_volume: dec("4"),
                taker_buy_base_volume: Some(dec("3")),
            }]
        );
    }

    /// Checks retention deletes old seconds and coverage and cuts a span that
    /// straddles the cut-off, as the Python retention test expects.
    #[tokio::test]
    async fn retention_prunes_old_seconds_and_coverage() {
        let store = store().await;
        let id: Instrument = "hyperliquid:perp:BTC".parse().unwrap();
        let rows: Vec<TradeSecond> = (0..5)
            .map(|index| second(T0 + index * 1_000, "10", "1", Some("1")))
            .collect();
        store
            .put(&id, &rows, &[Span::new(T0, T0 + 5_000)])
            .await
            .unwrap();
        store
            .put(&id, &[], &[Span::new(T0 - 9_000, T0 - 8_000)])
            .await
            .unwrap();
        assert_eq!(store.prune(T0 + 2_000).await.unwrap(), 2);
        let starts: Vec<u64> = store
            .seconds(&id, 0, T0 + 9_000)
            .await
            .unwrap()
            .into_iter()
            .map(|second| second.start_ms)
            .collect();
        assert_eq!(starts, [T0 + 2_000, T0 + 3_000, T0 + 4_000]);
        assert_eq!(
            store.coverage(&id, 0, T0 + 9_000).await.unwrap(),
            vec![Span::new(T0 + 2_000, T0 + 5_000)]
        );
        assert_eq!(store.prune(T0 + 100_000).await.unwrap(), 3);
        assert!(store.instruments().await.unwrap().is_empty());
    }

    /// Checks the archive survives a close and reopen of the database file.
    #[tokio::test]
    async fn survives_a_restart_in_a_new_connection() {
        let path = std::env::temp_dir().join(format!(
            "joseph-market-store-trade-restart-{}-{}.db",
            std::process::id(),
            NEXT_RESTART_DB.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&path);
        let url = format!("sqlite:///{}", path.display());
        let id: Instrument = "hyperliquid:perp:BTC".parse().unwrap();
        let rows: Vec<TradeSecond> = (0..3)
            .map(|index| {
                second(
                    T0 + index * 1_000,
                    &(10 + index).to_string(),
                    "1",
                    Some("1"),
                )
            })
            .collect();
        {
            let store = SqlStore::connect(&url).await.unwrap();
            store.migrate().await.unwrap();
            store
                .put(&id, &rows, &[Span::new(T0, T0 + 3_000)])
                .await
                .unwrap();
            store.close().await;
        }
        let store = SqlStore::connect(&url).await.unwrap();
        store.migrate().await.unwrap();
        assert_eq!(store.seconds(&id, T0, T0 + 3_000).await.unwrap(), rows);
        assert_eq!(
            store.coverage(&id, T0, T0 + 3_000).await.unwrap(),
            vec![Span::new(T0, T0 + 3_000)]
        );
        store.close().await;
        let _ = std::fs::remove_file(&path);
    }

    /// Checks decimals are stored in the Python `format_decimal` form.
    #[tokio::test]
    async fn writes_decimals_in_python_form() {
        let store = store().await;
        let id: Instrument = "hyperliquid:perp:BTC".parse().unwrap();
        let mut row = second(T0, "1.50", "2.500", Some("1"));
        row.quote_turnover = Some(dec("3.00"));
        store
            .put(&id, &[row], &[Span::new(T0, T0 + 1_000)])
            .await
            .unwrap();
        let stored: (String, String, String, String, String, String) = sqlx::query_as(
            "SELECT open, high, low, close, base_volume, quote_turnover \
             FROM trade_seconds WHERE start_ms = $1",
        )
        .bind(to_db(T0, "start_ms").unwrap())
        .fetch_one(&store.pool)
        .await
        .unwrap();
        assert_eq!(
            stored,
            (
                "1.5".to_owned(),
                "2.5".to_owned(),
                "0.5".to_owned(),
                "1.5".to_owned(),
                "2.5".to_owned(),
                "3".to_owned()
            )
        );
    }

    /// Checks writes beyond the statement chunk size delete and insert in
    /// bounded chunks and still round-trip.
    #[tokio::test]
    async fn chunks_writes_beyond_the_statement_size() {
        let store = store().await;
        let id: Instrument = "hyperliquid:perp:BTC".parse().unwrap();
        let count = CHUNK + 1;
        let rows: Vec<TradeSecond> = (0..count as u64)
            .map(|index| second(T0 + index * 1_000, "10", "1", Some("1")))
            .collect();
        let end = T0 + count as u64 * 1_000;
        store.put(&id, &rows, &[Span::new(T0, end)]).await.unwrap();
        assert_eq!(store.seconds(&id, T0, end).await.unwrap().len(), count);
        let mut rewrite = rows[0].clone();
        rewrite.close = dec("99");
        store.put(&id, &[rewrite], &[]).await.unwrap();
        assert_eq!(
            store.seconds(&id, T0, T0 + 1).await.unwrap()[0].close,
            dec("99")
        );
        assert_eq!(store.seconds(&id, T0, end).await.unwrap().len(), count);
    }
}
