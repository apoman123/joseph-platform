// SPDX-License-Identifier: MIT
//! `GET /v1/instruments`: exact-venue instrument search with the Python
//! registry's filters, ranking, limits and errors.
//!
//! Instruments come from an [`InstrumentDirectory`] port: the market-store
//! catalog cache or an in-memory catalog, seeded from a contract
//! `InstrumentList` at startup and, in live mode, refreshed from the venues
//! by [`crate::catalog::CatalogRefresher`].

use super::{
    V1,
    error::{Params, V1Error, py_repr},
};
use axum::{
    Json,
    extract::{Query, State},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{Instrument, MarketType, Venue};
use joseph_market_core::MarketError;
use serde_json::{Value, json};
use std::sync::Arc;

/// Default number of results, as in the Python route.
const DEFAULT_LIMIT: i64 = 500;
/// Largest number of results, as in the Python route.
const MAX_LIMIT: i64 = 5_000;

/// One catalog row: the contract `Instrument` body and its search columns.
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    /// Canonical instrument ID.
    pub instrument: Instrument,
    /// Base asset, such as `BTC`.
    pub canonical_base: String,
    /// Human-facing symbol.
    pub display_symbol: String,
    /// Optional English issuer or series name.
    pub name: Option<String>,
    /// Optional name in the listing market's language.
    pub local_name: Option<String>,
    /// Contract `InstrumentStatus`, such as `TRADING`.
    pub status: String,
    /// The contract `Instrument` object, served verbatim.
    pub body: Value,
}

/// Reason a value is not a contract `Instrument` or `InstrumentList`.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid contract instrument: {0}")]
pub struct ListingError(pub String);

impl Listing {
    /// Builds a listing from the contract `Instrument` object `body`.
    /// Returns an error when an identity or search field is missing.
    pub fn from_contract(body: Value) -> Result<Self, ListingError> {
        let text = |field: &str| {
            body.get(field)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| ListingError(format!("missing {field}")))
        };
        let optional = |field: &str| body.get(field).and_then(Value::as_str).map(str::to_owned);
        let instrument = text("instrument_id")?
            .parse()
            .map_err(|_| ListingError("bad instrument_id".into()))?;
        let canonical_base = body
            .pointer("/key/canonical_base")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ListingError("missing key.canonical_base".into()))?;
        Ok(Self {
            instrument,
            canonical_base,
            display_symbol: text("display_symbol")?,
            name: optional("name"),
            local_name: optional("local_name"),
            status: text("status")?,
            body,
        })
    }

    /// Parses a contract `InstrumentList` document in `text`.
    pub fn parse_list(text: &str) -> Result<Vec<Self>, ListingError> {
        let document: Value =
            serde_json::from_str(text).map_err(|err| ListingError(err.to_string()))?;
        document
            .get("instruments")
            .and_then(Value::as_array)
            .ok_or_else(|| ListingError("missing instruments".into()))?
            .iter()
            .cloned()
            .map(Self::from_contract)
            .collect()
    }

    /// Parses a contract `InstrumentList` document in `text`, skipping the
    /// instruments that are not valid contract `Instrument`s.
    ///
    /// A saved Market catalog can list venue symbols outside the contract
    /// ID alphabet (Binance lists perpetuals named in Chinese characters);
    /// one such row must not keep the service from starting. Returns the
    /// valid listings and the `instrument_id` (or position) of each skipped
    /// row. A document that is not an `InstrumentList` is still an error.
    pub fn parse_list_lenient(text: &str) -> Result<(Vec<Self>, Vec<String>), ListingError> {
        let document: Value =
            serde_json::from_str(text).map_err(|err| ListingError(err.to_string()))?;
        let rows = document
            .get("instruments")
            .and_then(Value::as_array)
            .ok_or_else(|| ListingError("missing instruments".into()))?;
        let mut listings = Vec::with_capacity(rows.len());
        let mut skipped = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            match Self::from_contract(row.clone()) {
                Ok(listing) => listings.push(listing),
                Err(_) => skipped.push(
                    row.get("instrument_id")
                        .and_then(Value::as_str)
                        .map_or_else(|| format!("#{index}"), str::to_owned),
                ),
            }
        }
        Ok((listings, skipped))
    }
}

/// Port listing the instruments of the enabled venues.
pub trait InstrumentDirectory: Send + Sync {
    /// Returns the listings of `venue`, or of every venue when `None`.
    fn listings(&self, venue: Option<Venue>) -> BoxFuture<'_, Result<Vec<Listing>, MarketError>>;
}

/// In-memory directory, used for fixtures and when no store is configured.
#[derive(Clone, Debug, Default)]
pub struct StaticDirectory {
    /// Every listing, in load order.
    listings: Vec<Listing>,
}

impl StaticDirectory {
    /// Creates a directory serving `listings`.
    pub fn new(listings: Vec<Listing>) -> Self {
        Self { listings }
    }
}

impl InstrumentDirectory for StaticDirectory {
    /// Returns the listings matching `venue`.
    fn listings(&self, venue: Option<Venue>) -> BoxFuture<'_, Result<Vec<Listing>, MarketError>> {
        let rows = self
            .listings
            .iter()
            .filter(|row| venue.is_none_or(|venue| row.instrument.venue() == venue))
            .cloned()
            .collect();
        Box::pin(async move { Ok(rows) })
    }
}

/// Directory backed by the market-store instrument catalog cache.
pub struct CatalogDirectory {
    /// Catalog repository.
    catalog: Arc<dyn joseph_market_store::InstrumentCatalog>,
}

impl CatalogDirectory {
    /// Creates a directory reading `catalog`.
    pub fn new(catalog: Arc<dyn joseph_market_store::InstrumentCatalog>) -> Self {
        Self { catalog }
    }
}

impl InstrumentDirectory for CatalogDirectory {
    /// Returns the cached listings of `venue`; a store failure is reported
    /// as an unavailable source and a corrupt row is skipped.
    fn listings(&self, venue: Option<Venue>) -> BoxFuture<'_, Result<Vec<Listing>, MarketError>> {
        Box::pin(async move {
            let entries = self.catalog.list(venue, None).await.map_err(|err| {
                eprintln!("instrument catalog read failed: {err}");
                MarketError::Unavailable
            })?;
            Ok(entries
                .into_iter()
                .filter_map(|entry| Listing::from_contract(entry.body).ok())
                .collect())
        })
    }
}

/// Returns the search rank of a contract status: tradable first, delisted last.
fn status_rank(status: &str) -> u8 {
    match status {
        "TRADING" => 0,
        "PRE_LAUNCH" => 1,
        "HALTED" => 2,
        "DELISTED" => 4,
        _ => 3,
    }
}

/// Sort key of a match: exact match, base prefix, status, venue order and
/// native ID, each ascending.
type RankKey = (u8, u8, u8, usize, String);

/// Resolves an OpenTern-style `HYPERLIQUID:{dex}:{COIN}` alias of a HIP-3
/// perpetual in `query` to its uppercased canonical ID
/// `HYPERLIQUID:PERP:{DEX}/{COIN}`, as the Python catalog does. Returns None
/// for any other text, including a canonical ID such as
/// `hyperliquid:perp:BTC`, whose middle part is a market type.
fn resolve_alias(query: &str) -> Option<String> {
    let mut parts = query.trim().splitn(3, ':');
    let (venue, dex, coin) = (parts.next()?, parts.next()?, parts.next()?);
    let alphanumeric = |text: &str, max: usize| {
        !text.is_empty()
            && text.len() <= max
            && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
    };
    (venue.eq_ignore_ascii_case("hyperliquid")
        && alphanumeric(dex, 16)
        && alphanumeric(coin, 32)
        && dex.to_ascii_lowercase().parse::<MarketType>().is_err())
    .then(|| format!("HYPERLIQUID:PERP:{dex}/{coin}").to_uppercase())
}

/// Filters `rows` by `market_type` and the case-insensitive `query`, ranks
/// them like the Python registry and keeps the first `limit`. `venues`
/// gives the configured venue order used as a tie breaker. An alias such as
/// `HYPERLIQUID:xyz:TSLA` matches only the instrument it names.
pub fn search(
    rows: Vec<Listing>,
    query: Option<&str>,
    market_type: Option<MarketType>,
    venues: &[Venue],
    limit: usize,
) -> Vec<Listing> {
    if let Some(alias) = resolve_alias(query.unwrap_or_default()) {
        return rows
            .into_iter()
            .filter(|row| market_type.is_none_or(|kind| row.instrument.market_type() == kind))
            .filter(|row| row.instrument.to_string().to_uppercase() == alias)
            .take(limit)
            .collect();
    }
    let needle = query.unwrap_or_default().trim().to_uppercase();
    let venue_rank = |venue: Venue| {
        venues
            .iter()
            .position(|item| *item == venue)
            .or_else(|| Venue::ALL.iter().position(|item| *item == venue))
            .unwrap_or(usize::MAX)
    };
    let mut matches: Vec<(RankKey, Listing)> = rows
        .into_iter()
        .filter(|row| market_type.is_none_or(|kind| row.instrument.market_type() == kind))
        .filter_map(|row| {
            let base = row.canonical_base.to_uppercase();
            let native = row.instrument.venue_market_id().to_uppercase();
            let names = [
                row.display_symbol.as_str(),
                row.name.as_deref().unwrap_or_default(),
                row.local_name.as_deref().unwrap_or_default(),
            ];
            if !needle.is_empty()
                && !base.contains(&needle)
                && !native.contains(&needle)
                && !names
                    .iter()
                    .any(|text| text.to_uppercase().contains(&needle))
            {
                return None;
            }
            let exact = u8::from(needle != base && needle != native);
            let prefix = u8::from(!base.starts_with(&needle));
            let key = (
                exact,
                prefix,
                status_rank(&row.status),
                venue_rank(row.instrument.venue()),
                native,
            );
            Some((key, row))
        })
        .collect();
    matches.sort_by(|left, right| left.0.cmp(&right.0));
    matches
        .into_iter()
        .take(limit)
        .map(|(_, row)| row)
        .collect()
}

/// Parses optional enum query value `value` of parameter `field` with
/// `parse`; an empty value is absent and an unknown one is a 422 error.
fn parse_enum<T>(
    value: Option<String>,
    field: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>, V1Error> {
    match value.as_deref() {
        None | Some("") => Ok(None),
        Some(raw) => parse(raw).map(Some).ok_or_else(|| {
            V1Error::validation(format!("{field} has an unsupported value {}", py_repr(raw)))
        }),
    }
}

/// Searches exact-venue instruments by `venue`, `market_type`, `q` and
/// `limit` (1..5000, default 500) and returns a contract `InstrumentList`.
pub async fn list(
    State(v1): State<Arc<V1>>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, V1Error> {
    let mut params = Params::new(pairs);
    let limit = params
        .integer("limit", Some(1), Some(MAX_LIMIT))
        .unwrap_or(DEFAULT_LIMIT);
    let venue_text = params.text("venue");
    let market_text = params.text("market_type");
    let query = params.text("q");
    params.finish()?;
    let venue = parse_enum(venue_text, "venue", |raw| raw.parse::<Venue>().ok())?;
    let market_type = parse_enum(market_text, "market_type", |raw| {
        raw.parse::<MarketType>().ok()
    })?;
    if let Some(venue) = venue {
        v1.check_venue(venue)?;
    }
    let rows = v1.instruments.listings(venue).await?;
    let rows = rows
        .into_iter()
        .filter(|row| v1.venue_enabled(row.instrument.venue()))
        .collect();
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let found = search(rows, query.as_deref(), market_type, &v1.venues, limit);
    Ok(Json(json!({
        "instruments": found.into_iter().map(|row| row.body).collect::<Vec<_>>(),
        "as_of_ms": v1.clock.now_ms(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a contract instrument body for `id` with `base` and `status`.
    fn listing(id: &str, base: &str, status: &str) -> Listing {
        Listing::from_contract(json!({
            "instrument_id": id,
            "key": {"canonical_base": base},
            "display_symbol": id.rsplit(':').next().unwrap(),
            "status": status,
            "name": null,
        }))
        .unwrap()
    }

    /// Ranks exact, prefix and status matches like the Python registry.
    #[test]
    fn ranks_like_the_python_registry() {
        let rows = vec![
            listing("binance:perp:WBTCUSDT", "WBTC", "TRADING"),
            listing("binance:perp:BTCDOMUSDT", "BTCDOM", "TRADING"),
            listing("okx:spot:BTC-USDT", "BTC", "TRADING"),
            listing("binance:perp:BTCUSDT", "BTC", "TRADING"),
            listing("binance:spot:BTCUSDT", "BTC", "DELISTED"),
            listing("binance:perp:ETHUSDT", "ETH", "TRADING"),
        ];
        let venues = [Venue::Binance, Venue::Okx];
        let ids = |found: Vec<Listing>| {
            found
                .into_iter()
                .map(|row| row.instrument.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(search(rows.clone(), Some(" btc "), None, &venues, 10)),
            [
                "binance:perp:BTCUSDT",
                "okx:spot:BTC-USDT",
                "binance:spot:BTCUSDT",
                "binance:perp:BTCDOMUSDT",
                "binance:perp:WBTCUSDT",
            ]
        );
        assert_eq!(
            ids(search(
                rows.clone(),
                None,
                Some(MarketType::Spot),
                &venues,
                1
            )),
            ["okx:spot:BTC-USDT"]
        );
        assert_eq!(search(rows, Some("doge"), None, &venues, 10), []);
    }

    /// Resolves the `HYPERLIQUID:{dex}:{COIN}` alias of a HIP-3 perpetual to
    /// its `hyperliquid:perp:{dex}/{COIN}` row only.
    #[test]
    fn resolves_hip3_aliases() {
        let rows = vec![
            listing("hyperliquid:perp:BTC", "BTC", "TRADING"),
            listing("hyperliquid:perp:xyz/TSLA", "TSLA", "TRADING"),
            listing("hyperliquid:perp:xyz/TSLA2", "TSLA2", "TRADING"),
            listing("binance:perp:TSLAUSDT", "TSLA", "TRADING"),
        ];
        let venues = [Venue::Hyperliquid, Venue::Binance];
        for alias in ["HYPERLIQUID:xyz:TSLA", " hyperliquid:XYZ:tsla "] {
            let found = search(rows.clone(), Some(alias), None, &venues, 10);
            assert_eq!(found.len(), 1, "{alias}");
            assert_eq!(found[0].instrument.to_string(), "hyperliquid:perp:xyz/TSLA");
        }
        assert_eq!(
            search(
                rows.clone(),
                Some("HYPERLIQUID:xyz:TSLA"),
                Some(MarketType::Spot),
                &venues,
                10
            ),
            []
        );
        assert_eq!(resolve_alias("hyperliquid:perp:BTC"), None);
        assert_eq!(resolve_alias("HYPERLIQUID:BTC"), None);
        assert_eq!(resolve_alias("HYPERLIQUID:xyz:TS-LA"), None);
        assert_eq!(search(rows, Some("xyz/TSLA"), None, &venues, 10).len(), 2);
    }

    /// Rejects bodies without identity fields and lists without instruments.
    #[test]
    fn validates_contract_bodies() {
        assert!(Listing::from_contract(json!({"instrument_id": "binance:perp:X"})).is_err());
        assert!(Listing::parse_list("{}").is_err());
        assert_eq!(
            Listing::parse_list("{\"instruments\": [], \"as_of_ms\": 0}").unwrap(),
            []
        );
    }

    /// Skips rows outside the contract (a Binance perpetual named in
    /// Chinese characters, a row without identity) and keeps the rest.
    #[test]
    fn lenient_list_skips_invalid_instruments() {
        let document = json!({
            "instruments": [
                {
                    "instrument_id": "binance:perp:BTCUSDT",
                    "key": {"canonical_base": "BTC"},
                    "display_symbol": "BTCUSDT",
                    "status": "TRADING",
                },
                {
                    "instrument_id": "binance:perp:龙虾USDT",
                    "key": {"canonical_base": "龙虾"},
                    "display_symbol": "龙虾USDT",
                    "status": "TRADING",
                },
                {"display_symbol": "X"},
            ],
            "as_of_ms": 0,
        })
        .to_string();
        assert!(Listing::parse_list(&document).is_err());
        let (listings, skipped) = Listing::parse_list_lenient(&document).unwrap();
        assert_eq!(listings.len(), 1);
        assert_eq!(listings[0].instrument.to_string(), "binance:perp:BTCUSDT");
        assert_eq!(skipped, ["binance:perp:龙虾USDT", "#2"]);
        assert!(Listing::parse_list_lenient("{}").is_err());
    }
}
