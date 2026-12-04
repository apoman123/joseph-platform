// SPDX-License-Identifier: AGPL-3.0-only
//! Python-compatible archive of recorded sparse one-minute bars.
//!
//! Mirrors `joseph.market_data.adapters.bar_archive_sql`: final 1m bars keyed
//! by instrument, provider and start in `sparse_bars`, and the spans in which
//! every bar of a provider is stored in `sparse_bar_coverage`. Decimals are
//! written in the Python `format_decimal` form (no trailing zeros, no
//! exponent), so rows match those the Python service writes.

use crate::{
    Instrument, Span, SparseBarArchive, SqlStore, StoreError, StoreFuture,
    spans::{clip_spans, merge_spans},
    sql::{decimal, decimal_opt, from_db, from_db_opt, parse_token, to_db, token},
};
use joseph_contracts::{BuyVolumeMethod, Candle, FeedState, Source, Timeframe};
use rust_decimal::Decimal;
use sqlx::{AnyConnection, Row, any::AnyRow};
use std::str::FromStr;

/// Width of a sparse bar, one minute, in milliseconds.
const MINUTE_MS: u64 = 60_000;
/// Longest stored source label; longer labels are cut, as in Python.
const SOURCE_LEN: usize = 64;

/// One recorded final one-minute bar of a sparse venue.
#[derive(Clone, Debug, PartialEq)]
pub struct SparseBar {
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
    /// Attribution of the taker-buy volume; dropped on read without a volume.
    pub taker_buy_method: Option<BuyVolumeMethod>,
    /// Optional number of trades.
    pub trade_count: Option<u64>,
    /// Optional exchange event time in UTC epoch milliseconds.
    pub event_ts_ms: Option<u64>,
    /// Free-form provenance label written by the recorder, such as `lighter.ws`.
    pub source: String,
    /// Local receipt time in UTC epoch milliseconds.
    pub received_at_ms: u64,
}

impl SparseBar {
    /// Returns the bar as a final, live one-minute contract candle of
    /// `instrument` on the UTC grid. Fails when the source label is not a
    /// contract `{venue}.rest` or `{venue}.ws` label.
    pub fn to_candle(&self, instrument: &Instrument) -> Result<Candle, StoreError> {
        let source = Source::from_str(&self.source).map_err(|_| {
            StoreError::Invalid(format!("source {:?} is not a contract label", self.source))
        })?;
        Ok(Candle {
            instrument_id: instrument.clone(),
            timeframe: Timeframe::Minute,
            start_ms: self.start_ms,
            end_ms: self.start_ms.saturating_add(MINUTE_MS),
            open: self.open,
            high: self.high,
            low: self.low,
            close: self.close,
            base_volume: self.base_volume,
            quote_turnover: self.quote_turnover,
            trade_count: self.trade_count,
            taker_buy_base_volume: self.taker_buy_base_volume,
            taker_buy_method: self.taker_buy_method,
            is_final: true,
            revision: 0,
            source,
            feed_state: FeedState::Live,
            received_at_ms: self.received_at_ms,
            event_ts_ms: self.event_ts_ms,
        })
    }
}

/// Formats `value` like Python's `decimals.format_decimal`.
fn python_decimal(value: Decimal) -> String {
    if value.is_zero() {
        return "0".into();
    }
    value.normalize().to_string()
}

/// Decodes a `sparse_bars` row.
fn decode(row: &AnyRow) -> Result<SparseBar, StoreError> {
    let text = |name: &str| row.try_get::<String, _>(name).map_err(StoreError::from);
    let taker = decimal_opt(
        row.try_get("taker_buy_base_volume")?,
        "taker_buy_base_volume",
    )?;
    let method: Option<String> = row.try_get("taker_buy_method")?;
    Ok(SparseBar {
        start_ms: from_db(row.try_get("start_ms")?, "start_ms")?,
        open: decimal(&text("open")?, "open")?,
        high: decimal(&text("high")?, "high")?,
        low: decimal(&text("low")?, "low")?,
        close: decimal(&text("close")?, "close")?,
        base_volume: decimal(&text("base_volume")?, "base_volume")?,
        quote_turnover: decimal_opt(row.try_get("quote_turnover")?, "quote_turnover")?,
        taker_buy_method: match (method, taker) {
            (Some(method), Some(_)) => Some(parse_token(&method, "taker_buy_method")?),
            _ => None,
        },
        taker_buy_base_volume: taker,
        trade_count: from_db_opt(row.try_get("trade_count")?, "trade_count")?,
        event_ts_ms: from_db_opt(row.try_get("event_ts_ms")?, "event_ts_ms")?,
        source: text("source")?,
        received_at_ms: from_db(row.try_get("received_at_ms")?, "received_at_ms")?,
    })
}

/// Unites `covered` with the stored spans of `instrument` and `provider` that
/// it touches, inside the caller's transaction.
async fn merge_coverage(
    conn: &mut AnyConnection,
    instrument: &str,
    provider: &str,
    covered: &[Span],
) -> Result<(), StoreError> {
    let fresh = merge_spans(covered.iter().copied());
    let (Some(first), Some(last)) = (fresh.first(), fresh.last()) else {
        return Ok(());
    };
    let rows = sqlx::query(
        "SELECT from_ms, to_ms FROM sparse_bar_coverage WHERE instrument_id = $1 \
         AND provider = $2 AND to_ms >= $3 AND from_ms <= $4",
    )
    .bind(instrument)
    .bind(provider)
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
        sqlx::query(
            "DELETE FROM sparse_bar_coverage WHERE instrument_id = $1 AND provider = $2 \
             AND from_ms = $3",
        )
        .bind(instrument)
        .bind(provider)
        .bind(to_db(span.from_ms, "from_ms")?)
        .execute(&mut *conn)
        .await?;
    }
    for span in merged {
        sqlx::query(
            "INSERT INTO sparse_bar_coverage (instrument_id, provider, from_ms, to_ms) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(instrument)
        .bind(provider)
        .bind(to_db(span.from_ms, "from_ms")?)
        .bind(to_db(span.to_ms, "to_ms")?)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

impl SqlStore {
    /// Stores `bars` and `covered` of `instrument` from `provider` atomically.
    async fn put_sparse(
        &self,
        instrument: &Instrument,
        provider: &str,
        bars: &[SparseBar],
        covered: &[Span],
    ) -> Result<(), StoreError> {
        let key = instrument.to_string();
        let mut tx = self.pool.begin().await?;
        for bar in bars {
            let method = bar.taker_buy_method.as_ref().map(token).transpose()?;
            let source: String = bar.source.chars().take(SOURCE_LEN).collect();
            sqlx::query(
                "INSERT INTO sparse_bars (instrument_id, provider, start_ms, open, high, low, \
                 close, base_volume, quote_turnover, taker_buy_base_volume, taker_buy_method, \
                 trade_count, event_ts_ms, source, received_at_ms) VALUES ($1, $2, $3, $4, $5, \
                 $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) \
                 ON CONFLICT (instrument_id, provider, start_ms) DO UPDATE SET \
                 open = excluded.open, high = excluded.high, low = excluded.low, \
                 close = excluded.close, base_volume = excluded.base_volume, \
                 quote_turnover = excluded.quote_turnover, \
                 taker_buy_base_volume = excluded.taker_buy_base_volume, \
                 taker_buy_method = excluded.taker_buy_method, \
                 trade_count = excluded.trade_count, event_ts_ms = excluded.event_ts_ms, \
                 source = excluded.source, received_at_ms = excluded.received_at_ms",
            )
            .bind(key.as_str())
            .bind(provider)
            .bind(to_db(bar.start_ms, "start_ms")?)
            .bind(python_decimal(bar.open))
            .bind(python_decimal(bar.high))
            .bind(python_decimal(bar.low))
            .bind(python_decimal(bar.close))
            .bind(python_decimal(bar.base_volume))
            .bind(bar.quote_turnover.map(python_decimal))
            .bind(bar.taker_buy_base_volume.map(python_decimal))
            .bind(method)
            .bind(
                bar.trade_count
                    .map(|count| to_db(count, "trade_count"))
                    .transpose()?,
            )
            .bind(
                bar.event_ts_ms
                    .map(|ts| to_db(ts, "event_ts_ms"))
                    .transpose()?,
            )
            .bind(source)
            .bind(to_db(bar.received_at_ms, "received_at_ms")?)
            .execute(&mut *tx)
            .await?;
        }
        merge_coverage(&mut tx, &key, provider, covered).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Returns stored bars of `instrument` from `provider` in `[from_ms, to_ms)`.
    async fn sparse_minutes(
        &self,
        instrument: &Instrument,
        provider: &str,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<Vec<SparseBar>, StoreError> {
        let rows = sqlx::query(
            "SELECT start_ms, open, high, low, close, base_volume, quote_turnover, \
             taker_buy_base_volume, taker_buy_method, trade_count, event_ts_ms, source, \
             received_at_ms FROM sparse_bars WHERE instrument_id = $1 AND provider = $2 \
             AND start_ms >= $3 AND start_ms < $4 ORDER BY start_ms",
        )
        .bind(instrument.to_string())
        .bind(provider)
        .bind(to_db(from_ms, "from_ms")?)
        .bind(to_db(to_ms, "to_ms")?)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode).collect()
    }

    /// Returns stored coverage of `instrument` from `provider` clipped to `[from_ms, to_ms)`.
    async fn sparse_coverage(
        &self,
        instrument: &Instrument,
        provider: &str,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<Vec<Span>, StoreError> {
        let rows = sqlx::query(
            "SELECT from_ms, to_ms FROM sparse_bar_coverage WHERE instrument_id = $1 \
             AND provider = $2 AND to_ms > $3 AND from_ms < $4 ORDER BY from_ms",
        )
        .bind(instrument.to_string())
        .bind(provider)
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
        Ok(clip_spans(&spans, from_ms, to_ms))
    }

    /// Deletes sparse bars before `before_ms` and cuts coverage there.
    async fn prune_sparse(&self, before_ms: u64) -> Result<u64, StoreError> {
        let before = to_db(before_ms, "before_ms")?;
        let mut tx = self.pool.begin().await?;
        let deleted = sqlx::query("DELETE FROM sparse_bars WHERE start_ms < $1")
            .bind(before)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        sqlx::query("DELETE FROM sparse_bar_coverage WHERE to_ms <= $1")
            .bind(before)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE sparse_bar_coverage SET from_ms = $1 WHERE from_ms < $1")
            .bind(before)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(deleted)
    }
}

impl SparseBarArchive for SqlStore {
    /// Stores `bars` and `covered` of `instrument` from `provider`.
    fn put<'a>(
        &'a self,
        instrument: &'a Instrument,
        provider: &'a str,
        bars: &'a [SparseBar],
        covered: &'a [Span],
    ) -> StoreFuture<'a, ()> {
        Box::pin(self.put_sparse(instrument, provider, bars, covered))
    }

    /// Returns stored bars of `instrument` from `provider` in `[from_ms, to_ms)`.
    fn minutes<'a>(
        &'a self,
        instrument: &'a Instrument,
        provider: &'a str,
        from_ms: u64,
        to_ms: u64,
    ) -> StoreFuture<'a, Vec<SparseBar>> {
        Box::pin(self.sparse_minutes(instrument, provider, from_ms, to_ms))
    }

    /// Returns coverage of `instrument` from `provider` in `[from_ms, to_ms)`.
    fn coverage<'a>(
        &'a self,
        instrument: &'a Instrument,
        provider: &'a str,
        from_ms: u64,
        to_ms: u64,
    ) -> StoreFuture<'a, Vec<Span>> {
        Box::pin(self.sparse_coverage(instrument, provider, from_ms, to_ms))
    }

    /// Deletes sparse bars before `before_ms`.
    fn prune(&self, before_ms: u64) -> StoreFuture<'_, u64> {
        Box::pin(self.prune_sparse(before_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a recorded bar starting at `start_ms` with `close`.
    fn bar(start_ms: u64, close: &str) -> SparseBar {
        SparseBar {
            start_ms,
            open: "1.50".parse().unwrap(),
            high: "2".parse().unwrap(),
            low: "1".parse().unwrap(),
            close: close.parse().unwrap(),
            base_volume: "0".parse().unwrap(),
            quote_turnover: None,
            taker_buy_base_volume: None,
            taker_buy_method: Some(BuyVolumeMethod::Classified),
            trade_count: Some(0),
            event_ts_ms: None,
            source: "lighter.ws".into(),
            received_at_ms: start_ms + 61_000,
        }
    }

    /// Checks the Python decimal format, upsert by start, the dropped method
    /// without volume, coverage merge and pruning.
    #[tokio::test]
    async fn stores_bars_and_coverage_like_python() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        let instrument: Instrument = "lighter:perp:ETH".parse().unwrap();
        store
            .put(
                &instrument,
                "lighter",
                &[bar(0, "1.20"), bar(60_000, "1")],
                &[Span::new(0, 120_000)],
            )
            .await
            .unwrap();
        store
            .put(
                &instrument,
                "lighter",
                &[bar(60_000, "3")],
                &[Span::new(120_000, 180_000)],
            )
            .await
            .unwrap();
        let (open,): (String,) = sqlx::query_as("SELECT open FROM sparse_bars WHERE start_ms = 0")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(open, "1.5");
        let bars = store
            .minutes(&instrument, "lighter", 0, 120_000)
            .await
            .unwrap();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[1].close, Decimal::from(3));
        assert_eq!(bars[0].taker_buy_method, None);
        assert_eq!(
            SparseBarArchive::coverage(&store, &instrument, "lighter", 30_000, 400_000)
                .await
                .unwrap(),
            vec![Span::new(30_000, 180_000)]
        );
        assert!(
            store
                .minutes(&instrument, "other", 0, 120_000)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(SparseBarArchive::prune(&store, 60_000).await.unwrap(), 1);
        assert_eq!(
            SparseBarArchive::coverage(&store, &instrument, "lighter", 0, 400_000)
                .await
                .unwrap(),
            vec![Span::new(60_000, 180_000)]
        );
        let candle = bars[1].to_candle(&instrument).unwrap();
        assert_eq!((candle.end_ms, candle.is_final), (120_000, true));
    }
}
