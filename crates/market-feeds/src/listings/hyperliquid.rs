// SPDX-License-Identifier: MIT
//! Hyperliquid perpetuals of the main dex and every HIP-3 builder dex from
//! `POST /info` (`metaAndAssetCtxs`, `perpDexs`, `perpCategories`,
//! `spotMeta`), as the Python adapter's `parse_universe` and
//! `_load_builder_dexes` list them.
//!
//! Builder-dex coins `{dex}:{COIN}` become `hyperliquid:perp:{dex}/{COIN}`
//! and take the asset class of their `perpCategories` category. The tick
//! size follows Hyperliquid's precision rule from the current mark price,
//! so it changes with the price. A builder dex whose request fails or whose
//! reply is malformed keeps the instruments of the previous listing, and
//! a failed `perpDexs` request reuses the previously listed dexes.

use super::{Body, VenueListing, optional_decimal, post_json, pow10, text, truthy};
use crate::http;
use futures_util::future::{BoxFuture, join_all};
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
};

/// Public REST origin.
pub const DEFAULT_ORIGIN: &str = "https://api.hyperliquid.xyz";
/// Perp prices carry at most this many decimals minus `szDecimals`.
const MAX_DECIMALS: i64 = 6;
/// Spot token index of USDC, the main dex collateral.
const USDC_TOKEN: i64 = 0;

/// Returns the asset class of a `perpCategories` `category`.
fn category_class(category: Option<&String>) -> &'static str {
    match category.map(|category| category.to_lowercase()).as_deref() {
        Some("stock" | "stocks" | "preipo") => "EQUITY",
        Some("indices" | "commodities" | "fx" | "rates") => "RWA",
        Some("crypto") => "CRYPTO",
        _ => "UNKNOWN",
    }
}

/// Returns whether `name` is a builder dex name an instrument ID can
/// carry: 1 to 16 lowercase letters or digits.
fn dex_name(name: &str) -> bool {
    (1..=16).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// Splits a native builder coin `{dex}:{COIN}` into its dex and coin when
/// an instrument ID can carry it.
fn split_coin(coin: &str) -> Option<(&str, &str)> {
    let (dex, name) = coin.split_once(':')?;
    let valid_name =
        (1..=32).contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_alphanumeric());
    (dex_name(dex) && valid_name).then_some((dex, name))
}

/// Returns the dex of a Joseph venue market ID, empty for the main dex.
fn dex_of(market_id: &str) -> &str {
    market_id.split_once('/').map_or("", |(dex, _)| dex)
}

/// Lists the builder dexes of a `perpDexs` reply in venue order.
fn parse_perp_dexs(payload: &Value) -> Vec<String> {
    let Some(rows) = payload.as_array() else {
        return Vec::new();
    };
    rows.iter()
        .filter(|row| row.is_object())
        .map(|row| text(row.get("name")))
        .filter(|name| dex_name(name))
        .collect()
}

/// Reads a `perpCategories` reply as categories keyed by native coin.
fn parse_categories(payload: Option<&Value>) -> HashMap<String, String> {
    let Some(rows) = payload.and_then(Value::as_array) else {
        return HashMap::new();
    };
    rows.iter()
        .filter_map(Value::as_array)
        .filter(|pair| pair.len() == 2)
        .map(|pair| (text(pair.first()), text(pair.get(1))))
        .collect()
}

/// Reads spot token names keyed by index from a `spotMeta` reply.
fn parse_token_names(payload: Option<&Value>) -> HashMap<i64, String> {
    let Some(tokens) = payload
        .and_then(|p| p.get("tokens"))
        .and_then(Value::as_array)
    else {
        return HashMap::new();
    };
    tokens
        .iter()
        .filter(|row| row.get("name").is_some())
        .filter_map(|row| {
            let index = row
                .get("index")
                .filter(|index| index.is_i64() || index.is_u64())?;
            Some((index.as_i64()?, text(row.get("name"))))
        })
        .collect()
}

/// Returns the collateral token index of a `metaAndAssetCtxs` `reply`.
fn collateral(reply: &Value) -> i64 {
    reply
        .get(0)
        .and_then(|meta| meta.get("collateralToken"))
        .filter(|token| token.is_i64() || token.is_u64())
        .and_then(Value::as_i64)
        .unwrap_or(USDC_TOKEN)
}

/// Derives the price increment from the `mark` price and `sz_decimals`:
/// the coarser of the fifth significant figure and the decimal limit, never
/// coarser than 1. The magnitude is taken in floating point, as Python does.
fn tick_size(mark: Option<Decimal>, sz_decimals: i64) -> Result<Decimal, MarketError> {
    let floor_tick = pow10(-(MAX_DECIMALS - sz_decimals))?;
    let Some(mark) = mark.filter(|mark| *mark > Decimal::ZERO) else {
        return Ok(floor_tick);
    };
    let value: f64 = mark
        .to_string()
        .parse()
        .map_err(|_| MarketError::Unavailable)?;
    // The magnitude of a positive decimal is a small integer.
    #[allow(clippy::cast_possible_truncation)]
    let magnitude = value.log10().floor() as i64;
    let sig_tick = pow10((magnitude - 4).clamp(-MAX_DECIMALS, 0))?;
    Ok(sig_tick.max(floor_tick))
}

/// Converts a `metaAndAssetCtxs` `meta` and `ctxs` of `dex` (empty for the
/// main dex) fetched at `now_ms`, with the builder coins' `categories` and
/// the dex's `settlement` token.
fn parse_universe(
    meta: &Value,
    ctxs: &Value,
    now_ms: u64,
    dex: &str,
    categories: &HashMap<String, String>,
    settlement: &str,
) -> Result<Vec<Value>, MarketError> {
    let universe = meta
        .get("universe")
        .and_then(Value::as_array)
        .ok_or(MarketError::Unavailable)?;
    let ctxs = ctxs.as_array().ok_or(MarketError::Unavailable)?;
    let mut rows = Vec::new();
    for (asset, ctx) in universe.iter().zip(ctxs) {
        let name = text(asset.get("name"));
        let coin = if dex.is_empty() || name.starts_with(&format!("{dex}:")) {
            name
        } else {
            format!("{dex}:{name}")
        };
        let (base, asset_class) = if dex.is_empty() {
            (coin.clone(), "CRYPTO")
        } else if let Some((_, base)) = split_coin(&coin) {
            (base.to_owned(), category_class(categories.get(&coin)))
        } else {
            continue;
        };
        let market_id = coin.replacen(':', "/", 1);
        let sz: i64 = text(asset.get("szDecimals"))
            .parse()
            .map_err(|_| MarketError::Unavailable)?;
        if !ctx.is_object() {
            return Err(MarketError::Unavailable);
        }
        let mark = optional_decimal(ctx.get("markPx"))?;
        let lot = pow10(-sz)?;
        rows.push(
            Body {
                venue: Venue::Hyperliquid,
                market_type: MarketType::Perp,
                venue_market_id: market_id,
                canonical_base: base,
                quote: "USD".into(),
                settlement: settlement.to_owned(),
                display_symbol: format!("{coin}-PERP"),
                tick_size: tick_size(mark, sz)?,
                lot_size: lot,
                min_qty: lot,
                max_qty: None,
                // Hyperliquid rejects orders worth less than 10 USDC.
                min_notional: Some(Decimal::TEN),
                contract_multiplier: Decimal::ONE,
                linear: true,
                status: if truthy(asset.get("isDelisted")).is_some() {
                    "DELISTED"
                } else {
                    "TRADING"
                },
                funding_interval_hours: Some(1.0),
                max_leverage: optional_decimal(asset.get("maxLeverage"))?,
                asset_class,
                source: "hyperliquid.rest",
                as_of_ms: now_ms,
                name: None,
                calendar: "24x7",
                listing_exchange: None,
                tick_ladder: Vec::new(),
            }
            .into_value(),
        );
    }
    Ok(rows)
}

/// Returns the `[meta, ctxs]` pair of a `metaAndAssetCtxs` `reply`.
fn pair(reply: &Value) -> Result<(&Value, &Value), MarketError> {
    match reply.as_array().map(Vec::as_slice) {
        Some([meta, ctxs]) => Ok((meta, ctxs)),
        _ => Err(MarketError::Unavailable),
    }
}

/// Source of `POST /info` replies.
pub trait Info: Send + Sync {
    /// Posts the request `body` and returns the reply.
    fn post(&self, body: Value) -> BoxFuture<'_, Result<Value, MarketError>>;
}

/// `POST /info` over HTTP.
struct HttpInfo {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// `{origin}/info`.
    url: String,
}

impl Info for HttpInfo {
    /// Posts `body` to the info endpoint.
    fn post(&self, body: Value) -> BoxFuture<'_, Result<Value, MarketError>> {
        Box::pin(async move { post_json(&self.client, &self.url, &body).await })
    }
}

/// Lists Hyperliquid's main and builder-dex perpetuals.
pub struct HyperliquidListing {
    /// Info endpoint.
    info: Arc<dyn Info>,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
    /// Bodies of the previous successful listing.
    previous: Mutex<Vec<Value>>,
}

impl HyperliquidListing {
    /// Lists from `origin`, stamping fetch times with `clock`. Returns
    /// Unavailable when the HTTP client cannot initialize.
    pub fn new(origin: impl Into<String>, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        let info = HttpInfo {
            client: http::client()?,
            url: format!("{}/info", origin.into()),
        };
        Ok(Self::with_info(Arc::new(info), clock))
    }

    /// Lists through the `info` endpoint, stamping fetch times with `clock`.
    pub fn with_info(info: Arc<dyn Info>, clock: Arc<dyn Clock>) -> Self {
        Self {
            info,
            clock,
            previous: Mutex::default(),
        }
    }

    /// Posts an info request of `kind` whose failure only degrades the
    /// listing, returning None on failure.
    async fn optional(&self, kind: &str) -> Option<Value> {
        match self.info.post(json!({"type": kind})).await {
            Ok(reply) => Some(reply),
            Err(err) => {
                eprintln!("hyperliquid {kind} failed: {err}");
                None
            }
        }
    }

    /// Lists the builder dexes' perpetuals fetched at `now_ms`; a dex that
    /// fails keeps its `previous` bodies.
    async fn builder_dexes(&self, now_ms: u64, previous: &[Value]) -> Vec<Value> {
        let known = |dex: &str| -> Vec<Value> {
            previous
                .iter()
                .filter(|body| {
                    dex_of(body["key"]["venue_market_id"].as_str().unwrap_or_default()) == dex
                })
                .cloned()
                .collect()
        };
        let dexes = match self.optional("perpDexs").await {
            Some(listed) => parse_perp_dexs(&listed),
            None => previous
                .iter()
                .map(|body| dex_of(body["key"]["venue_market_id"].as_str().unwrap_or_default()))
                .filter(|dex| !dex.is_empty())
                .map(str::to_owned)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        };
        if dexes.is_empty() {
            return Vec::new();
        }
        let replies = join_all(dexes.iter().map(|dex| async move {
            match self
                .info
                .post(json!({"type": "metaAndAssetCtxs", "dex": dex}))
                .await
            {
                Ok(reply) => Some(reply),
                Err(err) => {
                    eprintln!("hyperliquid dex {dex} failed: {err}");
                    None
                }
            }
        }))
        .await;
        let loaded = replies.iter().any(Option::is_some);
        let categories = if loaded {
            parse_categories(self.optional("perpCategories").await.as_ref())
        } else {
            HashMap::new()
        };
        let mut tokens = HashMap::new();
        if replies
            .iter()
            .flatten()
            .any(|reply| collateral(reply) != USDC_TOKEN)
        {
            tokens = parse_token_names(self.optional("spotMeta").await.as_ref());
        }
        tokens.insert(USDC_TOKEN, "USDC".to_owned());
        let mut rows = Vec::new();
        for (dex, reply) in dexes.iter().zip(&replies) {
            let mut dex_rows = known(dex);
            if let Some(reply) = reply {
                let settlement = tokens
                    .get(&collateral(reply))
                    .map_or("UNKNOWN", String::as_str);
                match pair(reply).and_then(|(meta, ctxs)| {
                    parse_universe(meta, ctxs, now_ms, dex, &categories, settlement)
                }) {
                    Ok(parsed) => dex_rows = parsed,
                    Err(err) => eprintln!("hyperliquid dex {dex} is malformed: {err}"),
                }
            }
            rows.extend(dex_rows);
        }
        rows
    }
}

impl VenueListing for HyperliquidListing {
    /// Returns Hyperliquid.
    fn venue(&self) -> Venue {
        Venue::Hyperliquid
    }

    /// Lists the main dex, then every builder dex.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let main = self.info.post(json!({"type": "metaAndAssetCtxs"})).await?;
            let now = self.clock.now_ms();
            let (meta, ctxs) = pair(&main)?;
            let mut rows = parse_universe(meta, ctxs, now, "", &HashMap::new(), "USDC")?;
            let previous = self
                .previous
                .lock()
                .expect("previous listing lock is never poisoned")
                .clone();
            rows.extend(self.builder_dexes(now, &previous).await);
            let rows = super::unique(rows);
            *self
                .previous
                .lock()
                .expect("previous listing lock is never poisoned") = rows.clone();
            Ok(rows)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};

    /// Fixed clock of the goldens.
    struct Fixed;

    impl Clock for Fixed {
        /// Returns the goldens' fetch time.
        fn now_ms(&self) -> u64 {
            NOW_MS
        }
    }

    /// Info endpoint answering from the recorded replies; request kinds or
    /// dexes in `down` fail.
    struct Recorded {
        /// Failing request kinds or dexes.
        down: Mutex<Vec<String>>,
    }

    impl Info for Recorded {
        /// Returns the recorded reply to `body`.
        fn post(&self, body: Value) -> BoxFuture<'_, Result<Value, MarketError>> {
            let kind = text(body.get("type"));
            let dex = body.get("dex").and_then(Value::as_str).map(str::to_owned);
            let down = self.down.lock().unwrap();
            let failed = down.contains(&kind) || dex.as_ref().is_some_and(|dex| down.contains(dex));
            let reply = match (kind.as_str(), dex.as_deref()) {
                _ if failed => Err(MarketError::Unavailable),
                ("metaAndAssetCtxs", None) => Ok(include_str!(
                    "../../../../joseph-market-engine/fixtures/venues/hyperliquid/meta_and_asset_ctxs.json"
                )),
                ("metaAndAssetCtxs", Some("xyz")) => Ok(include_str!(
                    "../../../../joseph-market-engine/fixtures/venues/hyperliquid/meta_and_asset_ctxs_xyz.json"
                )),
                ("metaAndAssetCtxs", Some("flx")) => Ok(include_str!(
                    "../../../../joseph-market-engine/fixtures/venues/hyperliquid/meta_and_asset_ctxs_flx.json"
                )),
                ("perpDexs", _) => Ok(include_str!(
                    "../../../../joseph-market-engine/fixtures/venues/hyperliquid/perp_dexs.json"
                )),
                ("perpCategories", _) => Ok(include_str!(
                    "../../../../joseph-market-engine/fixtures/venues/hyperliquid/perp_categories.json"
                )),
                ("spotMeta", _) => Ok(include_str!(
                    "../../../../joseph-market-engine/fixtures/venues/hyperliquid/spot_meta.json"
                )),
                _ => Err(MarketError::Unavailable),
            };
            let reply = reply.map(|text| serde_json::from_str(text).unwrap());
            Box::pin(async move { reply })
        }
    }

    /// Lists the main and builder dexes like the Python adapter.
    #[tokio::test]
    async fn matches_python_goldens() {
        let info = Arc::new(Recorded {
            down: Mutex::default(),
        });
        let listing = HyperliquidListing::with_info(info.clone(), Arc::new(Fixed));
        let bodies = listing.list().await.unwrap();
        assert_matches(
            &bodies,
            include_str!("../../fixtures/listings/hyperliquid.json"),
        );
        // A failed builder dex and dex list keep the previous rows.
        info.down
            .lock()
            .unwrap()
            .extend(["xyz".to_owned(), "perpDexs".to_owned()]);
        let again = listing.list().await.unwrap();
        assert_matches(
            &again,
            include_str!("../../fixtures/listings/hyperliquid.json"),
        );
        // The main dex is required.
        info.down
            .lock()
            .unwrap()
            .push("metaAndAssetCtxs".to_owned());
        assert!(listing.list().await.is_err());
    }

    /// Follows the fifth significant figure within the decimal limit.
    #[test]
    fn derives_ticks_from_the_mark() {
        let tick = |mark: &str, sz| {
            tick_size(Some(mark.parse().unwrap()), sz)
                .unwrap()
                .to_string()
        };
        assert_eq!(tick("59780.5", 5), "1");
        assert_eq!(tick("123456", 0), "1");
        assert_eq!(tick("3150.25", 4), "0.1");
        assert_eq!(tick("1.234", 0), "0.0001");
        assert_eq!(tick("0.00001234", 0), "0.000001");
        assert_eq!(tick_size(None, 2).unwrap().to_string(), "0.0001");
        assert_eq!(category_class(Some(&"Stocks".to_owned())), "EQUITY");
        assert_eq!(split_coin("xyz:TSLA"), Some(("xyz", "TSLA")));
        assert_eq!(split_coin("XYZ:TSLA"), None);
    }
}
