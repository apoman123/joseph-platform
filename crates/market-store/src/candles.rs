// SPDX-License-Identifier: MIT
//! Candle cache partitioned by series and price basis, with coverage.

use crate::{
    Candle, CandleRepository, Instrument, SeriesKey, Span, SqlStore, StoreError, StoreFuture,
    UpsertOutcome,
    spans::{clip_spans, merge_spans, subtract_spans},
    sql::{adjustment_text, decimal, decimal_opt, from_db, from_db_opt, parse_token, to_db, token},
};
use joseph_contracts::{BuyVolumeMethod, FeedState, Source};
use sqlx::{Any, AnyConnection, AssertSqlSafe, Row, any::AnyRow, query::Query};
use std::str::FromStr;

/// Columns of `candle_cache` in insert order.
const COLUMNS: &str = "instrument_id, provider, timeframe, price_adjustment, basis_epoch_ms, \
    start_ms, end_ms, open, high, low, close, base_volume, quote_turnover, trade_count, \
    taker_buy_base_volume, taker_buy_method, is_final, revision, source, feed_state, \
    received_at_ms, event_ts_ms";

/// Series predicate shared by the cache queries; binds `$1` to `$5`.
const SERIES: &str = "instrument_id = $1 AND provider = $2 AND timeframe = $3 \
    AND price_adjustment = $4 AND basis_epoch_ms = $5";

/// Decision for one incoming observation against the stored bar.
#[derive(Debug, Eq, PartialEq)]
enum Merge {
    /// Store the observation for a new start time.
    Insert,
    /// Replace an open bar or close it.
    Update,
    /// Replace a final bar that changed, with the given revision.
    Revise(u64),
    /// Keep the stored bar.
    Ignore,
}

/// Decides how `incoming` merges with the stored `previous` bar, mirroring
/// `joseph_market_core`'s stream merge.
fn decide(previous: Option<&Candle>, incoming: &Candle) -> Merge {
    let Some(old) = previous else {
        return Merge::Insert;
    };
    if old.is_final && !incoming.is_final {
        return Merge::Ignore;
    }
    if !incoming.is_final
        && (incoming.event_ts_ms.unwrap_or(incoming.received_at_ms)
            < old.event_ts_ms.unwrap_or(old.received_at_ms)
            || incoming.base_volume < old.base_volume)
    {
        return Merge::Ignore;
    }
    let same = (old.open, old.high, old.low, old.close, old.base_volume)
        == (
            incoming.open,
            incoming.high,
            incoming.low,
            incoming.close,
            incoming.base_volume,
        );
    if same && old.is_final == incoming.is_final {
        return Merge::Ignore;
    }
    if old.is_final {
        Merge::Revise(incoming.revision.max(old.revision.saturating_add(1)))
    } else {
        Merge::Update
    }
}

/// Column values identifying the series `key`.
struct SeriesBinds {
    /// Canonical instrument ID.
    instrument: String,
    /// Source family.
    provider: String,
    /// Timeframe token.
    timeframe: String,
    /// Adjustment token.
    adjustment: &'static str,
    /// Basis epoch, 0 when unversioned.
    epoch: i64,
}

impl SeriesBinds {
    /// Extracts the column values of `key`.
    fn new(key: &SeriesKey) -> Result<Self, StoreError> {
        Ok(Self {
            instrument: key.instrument.to_string(),
            provider: key.provider.clone(),
            timeframe: token(&key.timeframe)?,
            adjustment: adjustment_text(key.basis.adjustment),
            epoch: to_db(key.basis.epoch_ms.unwrap_or(0), "basis_epoch_ms")?,
        })
    }

    /// Binds the series columns as `$1` to `$5` of `query`.
    fn bind<'q>(
        &'q self,
        query: Query<'q, Any, sqlx::any::AnyArguments>,
    ) -> Query<'q, Any, sqlx::any::AnyArguments> {
        query
            .bind(self.instrument.as_str())
            .bind(self.provider.as_str())
            .bind(self.timeframe.as_str())
            .bind(self.adjustment)
            .bind(self.epoch)
    }
}

/// Decodes a `candle_cache` row of the series `key`.
fn decode(key: &SeriesKey, row: &AnyRow) -> Result<Candle, StoreError> {
    let text = |name: &str| row.try_get::<String, _>(name).map_err(StoreError::from);
    let method: Option<String> = row.try_get("taker_buy_method")?;
    let source: String = row.try_get("source")?;
    Ok(Candle {
        instrument_id: key.instrument.clone(),
        timeframe: key.timeframe,
        start_ms: from_db(row.try_get("start_ms")?, "start_ms")?,
        end_ms: from_db(row.try_get("end_ms")?, "end_ms")?,
        open: decimal(&text("open")?, "open")?,
        high: decimal(&text("high")?, "high")?,
        low: decimal(&text("low")?, "low")?,
        close: decimal(&text("close")?, "close")?,
        base_volume: decimal(&text("base_volume")?, "base_volume")?,
        quote_turnover: decimal_opt(row.try_get("quote_turnover")?, "quote_turnover")?,
        trade_count: from_db_opt(row.try_get("trade_count")?, "trade_count")?,
        taker_buy_base_volume: decimal_opt(
            row.try_get("taker_buy_base_volume")?,
            "taker_buy_base_volume",
        )?,
        taker_buy_method: method
            .map(|method| parse_token::<BuyVolumeMethod>(&method, "taker_buy_method"))
            .transpose()?,
        is_final: row.try_get::<i64, _>("is_final")? != 0,
        revision: from_db(row.try_get("revision")?, "revision")?,
        source: Source::from_str(&source)
            .map_err(|_| StoreError::Corrupt(format!("unknown source {source:?}")))?,
        feed_state: parse_token::<FeedState>(&text("feed_state")?, "feed_state")?,
        received_at_ms: from_db(row.try_get("received_at_ms")?, "received_at_ms")?,
        event_ts_ms: from_db_opt(row.try_get("event_ts_ms")?, "event_ts_ms")?,
    })
}

/// Reads the stored bar of the series `binds`/`key` starting at `start_ms`.
async fn stored(
    conn: &mut AnyConnection,
    key: &SeriesKey,
    binds: &SeriesBinds,
    start_ms: i64,
) -> Result<Option<Candle>, StoreError> {
    let sql = format!("SELECT {COLUMNS} FROM candle_cache WHERE {SERIES} AND start_ms = $6");
    let row = binds
        .bind(sqlx::query(AssertSqlSafe(sql.as_str())))
        .bind(start_ms)
        .fetch_optional(&mut *conn)
        .await?;
    row.map(|row| decode(key, &row)).transpose()
}

/// Writes `candle` with `revision` into the series `binds`, replacing any bar
/// with the same start.
async fn write(
    conn: &mut AnyConnection,
    binds: &SeriesBinds,
    candle: &Candle,
    revision: u64,
) -> Result<(), StoreError> {
    let sql = format!(
        "INSERT INTO candle_cache ({COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, \
         $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22) \
         ON CONFLICT (instrument_id, provider, timeframe, price_adjustment, basis_epoch_ms, start_ms) \
         DO UPDATE SET end_ms = excluded.end_ms, open = excluded.open, high = excluded.high, \
         low = excluded.low, close = excluded.close, base_volume = excluded.base_volume, \
         quote_turnover = excluded.quote_turnover, trade_count = excluded.trade_count, \
         taker_buy_base_volume = excluded.taker_buy_base_volume, \
         taker_buy_method = excluded.taker_buy_method, is_final = excluded.is_final, \
         revision = excluded.revision, source = excluded.source, \
         feed_state = excluded.feed_state, received_at_ms = excluded.received_at_ms, \
         event_ts_ms = excluded.event_ts_ms"
    );
    let method = candle.taker_buy_method.as_ref().map(token).transpose()?;
    binds
        .bind(sqlx::query(AssertSqlSafe(sql.as_str())))
        .bind(to_db(candle.start_ms, "start_ms")?)
        .bind(to_db(candle.end_ms, "end_ms")?)
        .bind(candle.open.to_string())
        .bind(candle.high.to_string())
        .bind(candle.low.to_string())
        .bind(candle.close.to_string())
        .bind(candle.base_volume.to_string())
        .bind(candle.quote_turnover.map(|value| value.to_string()))
        .bind(
            candle
                .trade_count
                .map(|count| to_db(count, "trade_count"))
                .transpose()?,
        )
        .bind(candle.taker_buy_base_volume.map(|value| value.to_string()))
        .bind(method)
        .bind(i64::from(candle.is_final))
        .bind(to_db(revision, "revision")?)
        .bind(candle.source.to_string())
        .bind(token(&candle.feed_state)?)
        .bind(to_db(candle.received_at_ms, "received_at_ms")?)
        .bind(
            candle
                .event_ts_ms
                .map(|ts| to_db(ts, "event_ts_ms"))
                .transpose()?,
        )
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Unites `covered` with the stored coverage of the series `binds` that it
/// touches, inside the caller's transaction.
async fn merge_coverage(
    conn: &mut AnyConnection,
    binds: &SeriesBinds,
    covered: &[Span],
) -> Result<(), StoreError> {
    let fresh = merge_spans(covered.iter().copied());
    let (Some(first), Some(last)) = (fresh.first(), fresh.last()) else {
        return Ok(());
    };
    let sql = format!(
        "SELECT from_ms, to_ms FROM candle_cache_coverage WHERE {SERIES} \
         AND to_ms >= $6 AND from_ms <= $7"
    );
    let rows = binds
        .bind(sqlx::query(AssertSqlSafe(sql.as_str())))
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
    let delete = format!("DELETE FROM candle_cache_coverage WHERE {SERIES} AND from_ms = $6");
    for span in &touching {
        binds
            .bind(sqlx::query(AssertSqlSafe(delete.as_str())))
            .bind(to_db(span.from_ms, "from_ms")?)
            .execute(&mut *conn)
            .await?;
    }
    let insert = "INSERT INTO candle_cache_coverage (instrument_id, provider, timeframe, \
        price_adjustment, basis_epoch_ms, from_ms, to_ms) VALUES ($1, $2, $3, $4, $5, $6, $7)";
    for span in merged {
        binds
            .bind(sqlx::query(insert))
            .bind(to_db(span.from_ms, "from_ms")?)
            .bind(to_db(span.to_ms, "to_ms")?)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

impl SqlStore {
    /// Merges `candles` and `covered` into the series `key` in one transaction.
    async fn upsert_candles(
        &self,
        key: &SeriesKey,
        candles: &[Candle],
        covered: &[Span],
    ) -> Result<UpsertOutcome, StoreError> {
        for candle in candles {
            if candle.instrument_id != key.instrument || candle.timeframe != key.timeframe {
                return Err(StoreError::Invalid(
                    "candle instrument or timeframe differs from its series".into(),
                ));
            }
            if candle.start_ms >= candle.end_ms {
                return Err(StoreError::Invalid(
                    "candle starts at or after its end".into(),
                ));
            }
        }
        let binds = SeriesBinds::new(key)?;
        let mut ordered: Vec<&Candle> = candles.iter().collect();
        ordered.sort_by_key(|candle| (candle.start_ms, candle.received_at_ms));
        let mut outcome = UpsertOutcome::default();
        let mut tx = self.pool.begin().await?;
        for candle in ordered {
            let start = to_db(candle.start_ms, "start_ms")?;
            let previous = stored(&mut tx, key, &binds, start).await?;
            let revision = match decide(previous.as_ref(), candle) {
                Merge::Ignore => {
                    outcome.ignored += 1;
                    continue;
                }
                Merge::Insert => {
                    outcome.inserted += 1;
                    candle.revision
                }
                Merge::Update => {
                    outcome.updated += 1;
                    previous.map_or(candle.revision, |old| candle.revision.max(old.revision))
                }
                Merge::Revise(revision) => {
                    outcome.revised += 1;
                    revision
                }
            };
            write(&mut tx, &binds, candle, revision).await?;
        }
        merge_coverage(&mut tx, &binds, covered).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Returns the bars of `key` starting in `[from_ms, to_ms)`.
    async fn candle_range(
        &self,
        key: &SeriesKey,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<Vec<Candle>, StoreError> {
        let binds = SeriesBinds::new(key)?;
        let sql = format!(
            "SELECT {COLUMNS} FROM candle_cache WHERE {SERIES} AND start_ms >= $6 \
             AND start_ms < $7 ORDER BY start_ms"
        );
        let rows = binds
            .bind(sqlx::query(AssertSqlSafe(sql.as_str())))
            .bind(to_db(from_ms, "from_ms")?)
            .bind(to_db(to_ms, "to_ms")?)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(|row| decode(key, row)).collect()
    }

    /// Returns the proven coverage of `key` inside `[from_ms, to_ms)`.
    async fn candle_coverage(
        &self,
        key: &SeriesKey,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<Vec<Span>, StoreError> {
        if from_ms >= to_ms {
            return Ok(Vec::new());
        }
        let binds = SeriesBinds::new(key)?;
        let sql = format!(
            "SELECT from_ms, to_ms FROM candle_cache_coverage WHERE {SERIES} \
             AND to_ms > $6 AND from_ms < $7 ORDER BY from_ms"
        );
        let rows = binds
            .bind(sqlx::query(AssertSqlSafe(sql.as_str())))
            .bind(to_db(from_ms, "from_ms")?)
            .bind(to_db(to_ms, "to_ms")?)
            .fetch_all(&self.pool)
            .await?;
        let mut spans = Vec::with_capacity(rows.len());
        for row in &rows {
            spans.push(Span::new(
                from_db(row.try_get("from_ms")?, "from_ms")?,
                from_db(row.try_get("to_ms")?, "to_ms")?,
            ));
        }
        let spans = clip_spans(&spans, from_ms, to_ms);
        if spans.is_empty() {
            return Ok(spans);
        }
        let open = format!(
            "SELECT start_ms, end_ms FROM candle_cache WHERE {SERIES} AND start_ms >= $6 \
             AND start_ms < $7 AND is_final = 0"
        );
        let rows = binds
            .bind(sqlx::query(AssertSqlSafe(open.as_str())))
            .bind(to_db(from_ms, "from_ms")?)
            .bind(to_db(to_ms, "to_ms")?)
            .fetch_all(&self.pool)
            .await?;
        let mut holes = Vec::with_capacity(rows.len());
        for row in &rows {
            holes.push(Span::new(
                from_db(row.try_get("start_ms")?, "start_ms")?,
                from_db(row.try_get("end_ms")?, "end_ms")?,
            ));
        }
        Ok(subtract_spans(spans, holes))
    }

    /// Returns the newest bar of `key`.
    async fn latest_candle(&self, key: &SeriesKey) -> Result<Option<Candle>, StoreError> {
        let binds = SeriesBinds::new(key)?;
        let sql = format!(
            "SELECT {COLUMNS} FROM candle_cache WHERE {SERIES} ORDER BY start_ms DESC LIMIT 1"
        );
        let row = binds
            .bind(sqlx::query(AssertSqlSafe(sql.as_str())))
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| decode(key, &row)).transpose()
    }

    /// Deletes other epochs of the adjustment of `basis` for `instrument`
    /// from `provider`.
    async fn retain_candle_basis(
        &self,
        instrument: &Instrument,
        provider: &str,
        basis: crate::Basis,
    ) -> Result<u64, StoreError> {
        let instrument = instrument.to_string();
        let adjustment = adjustment_text(basis.adjustment);
        let epoch = to_db(basis.epoch_ms.unwrap_or(0), "basis_epoch_ms")?;
        let mut tx = self.pool.begin().await?;
        let mut deleted = 0;
        for table in ["candle_cache", "candle_cache_coverage"] {
            let sql = format!(
                "DELETE FROM {table} WHERE instrument_id = $1 AND provider = $2 \
                 AND price_adjustment = $3 AND basis_epoch_ms <> $4"
            );
            let result = sqlx::query(AssertSqlSafe(sql.as_str()))
                .bind(instrument.as_str())
                .bind(provider)
                .bind(adjustment)
                .bind(epoch)
                .execute(&mut *tx)
                .await?;
            if table == "candle_cache" {
                deleted = result.rows_affected();
            }
        }
        tx.commit().await?;
        Ok(deleted)
    }

    /// Deletes bars before `before_ms` and cuts coverage at it.
    async fn prune_candles(&self, before_ms: u64) -> Result<u64, StoreError> {
        let before = to_db(before_ms, "before_ms")?;
        let mut tx = self.pool.begin().await?;
        let deleted = sqlx::query("DELETE FROM candle_cache WHERE start_ms < $1")
            .bind(before)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        sqlx::query("DELETE FROM candle_cache_coverage WHERE to_ms <= $1")
            .bind(before)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE candle_cache_coverage SET from_ms = $1 WHERE from_ms < $1")
            .bind(before)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(deleted)
    }
}

impl CandleRepository for SqlStore {
    /// Merges `candles` and `covered` into the series `key`.
    fn upsert<'a>(
        &'a self,
        key: &'a SeriesKey,
        candles: &'a [Candle],
        covered: &'a [Span],
    ) -> StoreFuture<'a, UpsertOutcome> {
        Box::pin(self.upsert_candles(key, candles, covered))
    }

    /// Returns the bars of `key` starting in `[from_ms, to_ms)`.
    fn range<'a>(
        &'a self,
        key: &'a SeriesKey,
        from_ms: u64,
        to_ms: u64,
    ) -> StoreFuture<'a, Vec<Candle>> {
        Box::pin(self.candle_range(key, from_ms, to_ms))
    }

    /// Returns the coverage of `key` inside `[from_ms, to_ms)`.
    fn coverage<'a>(
        &'a self,
        key: &'a SeriesKey,
        from_ms: u64,
        to_ms: u64,
    ) -> StoreFuture<'a, Vec<Span>> {
        Box::pin(self.candle_coverage(key, from_ms, to_ms))
    }

    /// Returns the newest bar of `key`.
    fn latest<'a>(&'a self, key: &'a SeriesKey) -> StoreFuture<'a, Option<Candle>> {
        Box::pin(self.latest_candle(key))
    }

    /// Deletes other epochs of `basis` for `instrument` from `provider`.
    fn retain_basis<'a>(
        &'a self,
        instrument: &'a Instrument,
        provider: &'a str,
        basis: crate::Basis,
    ) -> StoreFuture<'a, u64> {
        Box::pin(self.retain_candle_basis(instrument, provider, basis))
    }

    /// Deletes bars before `before_ms`.
    fn prune(&self, before_ms: u64) -> StoreFuture<'_, u64> {
        Box::pin(self.prune_candles(before_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Basis, PriceAdjustment, Timeframe};
    use rust_decimal::Decimal;

    /// Opens a migrated in-memory store.
    async fn store() -> SqlStore {
        let store = SqlStore::connect("sqlite::memory:").await.unwrap();
        store.migrate().await.unwrap();
        store
    }

    /// Builds the one-minute BTCUSDT series key for `basis`.
    fn key(basis: Basis) -> SeriesKey {
        SeriesKey {
            instrument: "binance:perp:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Minute,
            provider: "binance".into(),
            basis,
        }
    }

    /// Builds the minute bar starting at `start_ms` with `close`, finality
    /// `is_final` and exchange time `event_ts_ms`.
    fn bar(start_ms: u64, close: &str, is_final: bool, event_ts_ms: u64) -> Candle {
        Candle {
            instrument_id: "binance:perp:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Minute,
            start_ms,
            end_ms: start_ms + 60_000,
            open: "100.10".parse().unwrap(),
            high: "110".parse().unwrap(),
            low: "90".parse().unwrap(),
            close: close.parse().unwrap(),
            base_volume: "1.500".parse().unwrap(),
            quote_turnover: Some("150.0".parse().unwrap()),
            trade_count: Some(7),
            taker_buy_base_volume: None,
            taker_buy_method: Some(BuyVolumeMethod::Taker),
            is_final,
            revision: 0,
            source: Source::BINANCE_WS,
            feed_state: FeedState::Live,
            received_at_ms: event_ts_ms + 5,
            event_ts_ms: Some(event_ts_ms),
        }
    }

    /// Checks insert, update, stale, reopen, duplicate and revision handling
    /// and that decimals keep their scale.
    #[tokio::test]
    async fn merges_observations_with_revisions() {
        let store = store().await;
        let key = key(Basis::default());
        let outcome = store
            .upsert(&key, &[bar(0, "101", false, 10)], &[])
            .await
            .unwrap();
        assert_eq!(outcome.inserted, 1);
        let outcome = store
            .upsert(
                &key,
                &[
                    bar(0, "102", false, 5),
                    bar(0, "103", true, 60_000),
                    bar(0, "104", false, 61_000),
                ],
                &[],
            )
            .await
            .unwrap();
        assert_eq!((outcome.updated, outcome.ignored), (1, 2));
        let outcome = store
            .upsert(&key, &[bar(0, "103", true, 60_000)], &[])
            .await
            .unwrap();
        assert_eq!(outcome.ignored, 1);
        let outcome = store
            .upsert(&key, &[bar(0, "105", true, 62_000)], &[])
            .await
            .unwrap();
        assert_eq!(outcome.revised, 1);
        let stored = store.range(&key, 0, 60_000).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].close, Decimal::from(105));
        assert_eq!(stored[0].revision, 1);
        assert_eq!(stored[0].open.to_string(), "100.10");
        assert_eq!(stored[0].base_volume.to_string(), "1.500");
        assert_eq!(stored[0].taker_buy_method, Some(BuyVolumeMethod::Taker));
        assert_eq!(store.latest(&key).await.unwrap(), Some(stored[0].clone()));
    }

    /// Checks that mismatched series and empty bars are refused.
    #[tokio::test]
    async fn rejects_candles_outside_the_series() {
        let store = store().await;
        let mut other = bar(0, "1", true, 1);
        other.timeframe = Timeframe::Hour;
        assert!(matches!(
            store.upsert(&key(Basis::default()), &[other], &[]).await,
            Err(StoreError::Invalid(_))
        ));
        let mut empty = bar(0, "1", true, 1);
        empty.end_ms = 0;
        assert!(
            store
                .upsert(&key(Basis::default()), &[empty], &[])
                .await
                .is_err()
        );
    }

    /// Checks coverage union, clipping and removal of open-bar slots.
    #[tokio::test]
    async fn merges_and_clips_coverage() {
        let store = store().await;
        let key = key(Basis::default());
        store
            .upsert(
                &key,
                &[],
                &[Span::new(0, 120_000), Span::new(300_000, 360_000)],
            )
            .await
            .unwrap();
        store
            .upsert(
                &key,
                &[bar(180_000, "1", false, 1)],
                &[Span::new(120_000, 240_000)],
            )
            .await
            .unwrap();
        assert_eq!(
            store.coverage(&key, 60_000, 400_000).await.unwrap(),
            vec![Span::new(60_000, 180_000), Span::new(300_000, 360_000)]
        );
        let rows: Vec<(i64, i64)> =
            sqlx::query_as("SELECT from_ms, to_ms FROM candle_cache_coverage ORDER BY from_ms")
                .fetch_all(&store.pool)
                .await
                .unwrap();
        assert_eq!(rows, vec![(0, 240_000), (300_000, 360_000)]);
    }

    /// Checks that bases are isolated and that a new epoch drops old ones.
    #[tokio::test]
    async fn isolates_price_basis_epochs() {
        let store = store().await;
        let old = Basis {
            adjustment: PriceAdjustment::Split,
            epoch_ms: Some(1),
        };
        let new = Basis {
            adjustment: PriceAdjustment::Split,
            epoch_ms: Some(2),
        };
        let raw = Basis::default();
        for basis in [old, new, raw] {
            store
                .upsert(
                    &key(basis),
                    &[bar(0, "1", true, 1)],
                    &[Span::new(0, 60_000)],
                )
                .await
                .unwrap();
        }
        let mut changed = bar(0, "9", true, 2);
        changed.revision = 0;
        store.upsert(&key(new), &[changed], &[]).await.unwrap();
        assert_eq!(
            store.range(&key(old), 0, 60_000).await.unwrap()[0].close,
            Decimal::ONE
        );
        assert_eq!(
            store.range(&key(new), 0, 60_000).await.unwrap()[0].close,
            Decimal::from(9)
        );
        let instrument = key(new).instrument;
        assert_eq!(
            store
                .retain_basis(&instrument, "binance", new)
                .await
                .unwrap(),
            1
        );
        assert!(store.range(&key(old), 0, 60_000).await.unwrap().is_empty());
        assert!(
            store
                .coverage(&key(old), 0, 60_000)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(store.range(&key(raw), 0, 60_000).await.unwrap().len(), 1);
        assert_eq!(
            store.coverage(&key(new), 0, 60_000).await.unwrap(),
            vec![Span::new(0, 60_000)]
        );
    }

    /// Checks that pruning drops old bars and cuts coverage.
    #[tokio::test]
    async fn prunes_old_bars_and_coverage() {
        let store = store().await;
        let key = key(Basis::default());
        store
            .upsert(
                &key,
                &[
                    bar(0, "1", true, 1),
                    bar(60_000, "1", true, 1),
                    bar(120_000, "1", true, 1),
                ],
                &[Span::new(0, 180_000)],
            )
            .await
            .unwrap();
        assert_eq!(store.prune(60_000).await.unwrap(), 1);
        assert_eq!(store.range(&key, 0, 200_000).await.unwrap().len(), 2);
        assert_eq!(
            store.coverage(&key, 0, 200_000).await.unwrap(),
            vec![Span::new(60_000, 180_000)]
        );
    }
}
