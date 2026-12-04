// SPDX-License-Identifier: AGPL-3.0-only
//! Instrument catalog cache holding contract `Instrument` bodies.

use crate::{
    Instrument, InstrumentCatalog, MarketType, SqlStore, StoreError, StoreFuture, Venue,
    sql::{json_text, parse_json, to_db},
};
use serde_json::Value;
use sqlx::{AnyConnection, Row, any::AnyRow};

/// One cached instrument: its contract body plus the fields searches use.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogEntry {
    /// Canonical instrument ID.
    pub instrument: Instrument,
    /// Canonical base asset from `key.canonical_base`.
    pub canonical_base: String,
    /// Human-facing symbol.
    pub display_symbol: String,
    /// Optional English issuer or series name.
    pub name: Option<String>,
    /// Optional name in the listing market's language.
    pub local_name: Option<String>,
    /// Contract `InstrumentStatus` token, such as `TRADING`.
    pub status: String,
    /// When the metadata was fetched, in UTC epoch milliseconds.
    pub as_of_ms: u64,
    /// The whole contract `Instrument` object, stored verbatim.
    pub body: Value,
}

/// Returns the string member `field` of `body`, failing with `invalid`.
fn required(
    body: &Value,
    field: &str,
    invalid: fn(String) -> StoreError,
) -> Result<String, StoreError> {
    body.get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| invalid(format!("instrument body lacks {field}")))
}

/// Returns the optional string member `field` of `body`.
fn optional(body: &Value, field: &str) -> Option<String> {
    body.get(field).and_then(Value::as_str).map(str::to_owned)
}

/// Builds an entry from the contract `body`, reporting problems with `invalid`.
fn parse_entry(body: Value, invalid: fn(String) -> StoreError) -> Result<CatalogEntry, StoreError> {
    let id = required(&body, "instrument_id", invalid)?;
    let instrument: Instrument = id
        .parse()
        .map_err(|_| invalid(format!("unsupported instrument_id {id:?}")))?;
    let canonical_base = body
        .get("key")
        .map(|key| required(key, "canonical_base", invalid))
        .transpose()?
        .ok_or_else(|| invalid("instrument body lacks key".into()))?;
    let as_of_ms = body
        .get("as_of_ms")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("instrument body lacks as_of_ms".into()))?;
    Ok(CatalogEntry {
        instrument,
        canonical_base,
        display_symbol: required(&body, "display_symbol", invalid)?,
        name: optional(&body, "name"),
        local_name: optional(&body, "local_name"),
        status: required(&body, "status", invalid)?,
        as_of_ms,
        body,
    })
}

impl CatalogEntry {
    /// Builds an entry from a contract `Instrument` object `body`, reading
    /// its ID, base, symbol, names, status and fetch time.
    pub fn from_contract(body: Value) -> Result<Self, StoreError> {
        parse_entry(body, StoreError::Invalid)
    }
}

/// Decodes an `instrument_catalog` row from its stored body.
fn decode(row: &AnyRow) -> Result<CatalogEntry, StoreError> {
    let text: String = row.try_get("body_json")?;
    parse_entry(parse_json(&text, "body_json")?, StoreError::Corrupt)
}

/// Inserts or replaces `entry` inside the caller's transaction.
async fn write(conn: &mut AnyConnection, entry: &CatalogEntry) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO instrument_catalog (instrument_id, venue, market_type, canonical_base, \
         display_symbol, name, local_name, status, as_of_ms, body_json) VALUES ($1, $2, $3, $4, \
         $5, $6, $7, $8, $9, $10) ON CONFLICT (instrument_id) DO UPDATE SET \
         venue = excluded.venue, market_type = excluded.market_type, \
         canonical_base = excluded.canonical_base, display_symbol = excluded.display_symbol, \
         name = excluded.name, local_name = excluded.local_name, status = excluded.status, \
         as_of_ms = excluded.as_of_ms, body_json = excluded.body_json",
    )
    .bind(entry.instrument.to_string())
    .bind(entry.instrument.venue().as_str())
    .bind(entry.instrument.market_type().as_str())
    .bind(entry.canonical_base.as_str())
    .bind(entry.display_symbol.as_str())
    .bind(entry.name.as_deref())
    .bind(entry.local_name.as_deref())
    .bind(entry.status.as_str())
    .bind(to_db(entry.as_of_ms, "as_of_ms")?)
    .bind(json_text(&entry.body)?)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

impl SqlStore {
    /// Replaces the entries of `venue` with `entries` in one transaction.
    async fn replace_catalog_venue(
        &self,
        venue: Venue,
        entries: &[CatalogEntry],
    ) -> Result<u64, StoreError> {
        if entries
            .iter()
            .any(|entry| entry.instrument.venue() != venue)
        {
            return Err(StoreError::Invalid(
                "catalog entry belongs to another venue".into(),
            ));
        }
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM instrument_catalog WHERE venue = $1")
            .bind(venue.as_str())
            .execute(&mut *tx)
            .await?;
        for entry in entries {
            write(&mut tx, entry).await?;
        }
        tx.commit().await?;
        Ok(entries.len() as u64)
    }

    /// Inserts or replaces `entries` in one transaction.
    async fn upsert_catalog(&self, entries: &[CatalogEntry]) -> Result<u64, StoreError> {
        let mut tx = self.pool.begin().await?;
        for entry in entries {
            write(&mut tx, entry).await?;
        }
        tx.commit().await?;
        Ok(entries.len() as u64)
    }

    /// Lists entries filtered by the optional `venue` and `market_type`.
    async fn list_catalog(
        &self,
        venue: Option<Venue>,
        market_type: Option<MarketType>,
    ) -> Result<Vec<CatalogEntry>, StoreError> {
        let rows = sqlx::query(
            "SELECT body_json FROM instrument_catalog WHERE ($1 = '' OR venue = $1) \
             AND ($2 = '' OR market_type = $2) ORDER BY instrument_id",
        )
        .bind(venue.map_or("", Venue::as_str))
        .bind(market_type.map_or("", MarketType::as_str))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(decode).collect()
    }

    /// Returns the entry of `instrument`.
    async fn catalog_entry(
        &self,
        instrument: &Instrument,
    ) -> Result<Option<CatalogEntry>, StoreError> {
        let row = sqlx::query("SELECT body_json FROM instrument_catalog WHERE instrument_id = $1")
            .bind(instrument.to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(decode).transpose()
    }
}

impl InstrumentCatalog for SqlStore {
    /// Replaces the entries of `venue` with `entries`.
    fn replace_venue<'a>(
        &'a self,
        venue: Venue,
        entries: &'a [CatalogEntry],
    ) -> StoreFuture<'a, u64> {
        Box::pin(self.replace_catalog_venue(venue, entries))
    }

    /// Inserts or replaces `entries`.
    fn upsert_entries<'a>(&'a self, entries: &'a [CatalogEntry]) -> StoreFuture<'a, u64> {
        Box::pin(self.upsert_catalog(entries))
    }

    /// Lists entries of the optional `venue` and `market_type`.
    fn list(
        &self,
        venue: Option<Venue>,
        market_type: Option<MarketType>,
    ) -> StoreFuture<'_, Vec<CatalogEntry>> {
        Box::pin(self.list_catalog(venue, market_type))
    }

    /// Returns the entry of `instrument`.
    fn entry<'a>(&'a self, instrument: &'a Instrument) -> StoreFuture<'a, Option<CatalogEntry>> {
        Box::pin(self.catalog_entry(instrument))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Builds a contract body for `id` with base `base` and tick `tick`.
    fn body(id: &str, base: &str, tick: &str) -> Value {
        serde_json::from_str(&format!(
            r#"{{"instrument_id":"{id}","key":{{"canonical_base":"{base}"}},"display_symbol":"{base}/USDT",
            "tick_size":{tick:?},"status":"TRADING","as_of_ms":5,"funding_interval_hours":8.0,"name":null}}"#
        ))
        .unwrap()
    }

    /// Checks parsing, atomic venue replacement, filters and exact bodies.
    #[tokio::test]
    async fn replaces_and_lists_venue_entries() {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        let btc = CatalogEntry::from_contract(body("binance:perp:BTCUSDT", "BTC", "0.10")).unwrap();
        let eth = CatalogEntry::from_contract(body("binance:spot:ETHUSDT", "ETH", "0.01")).unwrap();
        let okx = CatalogEntry::from_contract(body("okx:spot:BTC-USDT", "BTC", "0.1")).unwrap();
        assert_eq!(btc.canonical_base, "BTC");
        store
            .upsert_entries(std::slice::from_ref(&okx))
            .await
            .unwrap();
        store
            .replace_venue(Venue::Binance, &[btc.clone(), eth.clone()])
            .await
            .unwrap();
        assert_eq!(store.list(None, None).await.unwrap().len(), 3);
        store
            .replace_venue(Venue::Binance, std::slice::from_ref(&btc))
            .await
            .unwrap();
        let listed = store.list(Some(Venue::Binance), None).await.unwrap();
        assert_eq!(listed, vec![btc.clone()]);
        assert_eq!(listed[0].body["tick_size"].to_string(), "\"0.10\"");
        assert_eq!(listed[0].body["funding_interval_hours"].to_string(), "8.0");
        assert!(
            store
                .list(None, Some(MarketType::Perp))
                .await
                .unwrap()
                .len()
                == 1
        );
        assert_eq!(store.entry(&okx.instrument).await.unwrap(), Some(okx));
        assert!(store.replace_venue(Venue::Okx, &[btc]).await.is_err());
        assert!(CatalogEntry::from_contract(json!({"instrument_id": "x"})).is_err());
    }
}
