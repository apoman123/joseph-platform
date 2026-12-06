// SPDX-License-Identifier: MIT
//! Hyperliquid perpetual snapshots, as the Python adapter builds them.
//!
//! A snapshot reads the coin's asset context from its dex's
//! `metaAndAssetCtxs` (main dex without a `dex` parameter, HIP-3 dexes with
//! one; reused for 2 s as in Python) and the top of `l2Book`. It has no last
//! price, measures the change against `prevDayPx`, values open interest at
//! the mark and reports the hourly predicted funding due at the next full
//! hour. A coin missing from its dex's universe returns InvalidRequest.
//! [Info endpoint](https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/info-endpoint)

use crate::{
    binance_ticker::{decimal, optional_decimal, python_percent},
    http::{self, MAX_RESPONSE_BYTES},
    hyperliquid::{coin, contexts_request, parse_book_reply},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{FeedState, Instrument};
use joseph_market_core::{
    Clock, MarketError,
    snapshot::{Funding, FundingKind, MarketSnapshot, OpenInterest, SnapshotPort},
};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

/// Provenance of every Hyperliquid snapshot field.
const SOURCE: &str = "hyperliquid.rest";
/// Milliseconds a `metaAndAssetCtxs` reply is reused, as in Python.
const CONTEXT_TTL_MS: u64 = 2_000;
/// One hour in milliseconds.
const HOUR_MS: u64 = 3_600_000;

/// Public Hyperliquid REST origin of the info endpoint.
#[derive(Clone)]
pub struct HyperliquidTickerEndpoints {
    /// HTTP origin serving `POST /info`.
    pub rest: String,
}

impl Default for HyperliquidTickerEndpoints {
    /// Uses the public production origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.hyperliquid.xyz".into(),
        }
    }
}

/// Builds Hyperliquid snapshots from asset contexts and the REST book.
pub struct HyperliquidTicker {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: HyperliquidTickerEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Recent `metaAndAssetCtxs` replies keyed by request, with their time.
    contexts: Mutex<HashMap<String, (u64, Arc<Value>)>>,
}

impl HyperliquidTicker {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: HyperliquidTickerEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
            contexts: Mutex::default(),
        })
    }

    /// Posts `body` to the info endpoint.
    async fn post(&self, body: &Value) -> Result<http::Reply, MarketError> {
        let url = format!("{}/info", self.endpoints.rest.trim_end_matches('/'));
        http::send(self.http.post(url).json(body), MAX_RESPONSE_BYTES).await
    }

    /// Returns the `metaAndAssetCtxs` reply of `instrument`'s dex, reusing
    /// one younger than 2 s. HTTP 400 and 422 (an unknown dex) return
    /// InvalidRequest.
    async fn contexts(&self, instrument: &Instrument) -> Result<Arc<Value>, MarketError> {
        let request = contexts_request(instrument);
        let key = request.to_string();
        let now = self.clock.now_ms();
        if let Some((at, reply)) = self
            .contexts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            && now.saturating_sub(*at) < CONTEXT_TTL_MS
        {
            return Ok(reply.clone());
        }
        let reply = self.post(&request).await?;
        let value = match reply.status {
            200 => serde_json::from_slice::<Value>(&reply.body)
                .map(Arc::new)
                .map_err(|_| MarketError::Unavailable)?,
            400 | 422 => {
                return Err(MarketError::InvalidRequest(
                    "instrument is not listed by the venue",
                ));
            }
            _ => return Err(MarketError::Unavailable),
        };
        let mut contexts = self.contexts.lock().unwrap_or_else(PoisonError::into_inner);
        contexts.retain(|_, (at, _)| now.saturating_sub(*at) < CONTEXT_TTL_MS);
        contexts.insert(key, (now, value.clone()));
        Ok(value)
    }

    /// Returns the best bid and ask of `coin`'s REST book.
    async fn top(&self, coin: &str) -> Result<(Option<Decimal>, Option<Decimal>), MarketError> {
        let reply = self.post(&json!({"type": "l2Book", "coin": coin})).await?;
        let book = parse_book_reply(reply.status, &reply.body, coin, self.clock.now_ms())?;
        Ok((
            book.bids.iter().map(|level| level.0).max(),
            book.asks.iter().map(|level| level.0).min(),
        ))
    }

    /// Builds the snapshot of `instrument`.
    async fn fetch(&self, instrument: &Instrument) -> Result<MarketSnapshot, MarketError> {
        let coin = coin(instrument)?;
        let contexts = self.contexts(instrument).await?;
        let context = asset_context(&contexts, &coin)?.clone();
        let (bid, ask) = self.top(&coin).await?;
        snapshot(instrument, &context, bid, ask, self.clock.now_ms())
    }
}

impl SnapshotPort for HyperliquidTicker {
    /// Returns the snapshot of a main-dex or HIP-3 perpetual.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Returns the asset context of the native `coin` (`BTC` or `xyz:TSLA`) in
/// a `[meta, ctxs]` reply; a coin outside the universe returns InvalidRequest.
fn asset_context<'a>(reply: &'a Value, coin: &str) -> Result<&'a Value, MarketError> {
    let universe = reply[0]["universe"]
        .as_array()
        .ok_or(MarketError::Unavailable)?;
    let contexts = reply[1].as_array().ok_or(MarketError::Unavailable)?;
    let dex = coin.split_once(':').map(|(dex, _)| dex);
    universe
        .iter()
        .zip(contexts)
        .find(|(asset, _)| {
            let name = asset["name"].as_str().unwrap_or_default();
            match dex {
                None => name == coin,
                // Builder dexes already prefix their universe names.
                Some(dex) if name.starts_with(&format!("{dex}:")) => name == coin,
                Some(dex) => format!("{dex}:{name}") == coin,
            }
        })
        .map(|(_, context)| context)
        .ok_or(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        ))
}

/// Assembles the snapshot of `instrument` from its asset `context` and the
/// book's best `bid` and `ask` received at `now_ms`.
fn snapshot(
    instrument: &Instrument,
    context: &Value,
    bid: Option<Decimal>,
    ask: Option<Decimal>,
    now_ms: u64,
) -> Result<MarketSnapshot, MarketError> {
    let mark = decimal(&context["markPx"])?;
    let change = optional_decimal(&context["prevDayPx"])?
        .filter(|prev| *prev > Decimal::ZERO)
        .and_then(|prev| python_percent(mark - prev, prev));
    let oi = decimal(&context["openInterest"])?;
    let next_hour = (now_ms / HOUR_MS + 1) * HOUR_MS;
    Ok(MarketSnapshot {
        instrument: instrument.clone(),
        feed_state: FeedState::Live,
        source: SOURCE.to_owned(),
        as_of_ms: now_ms,
        last: None,
        mark: Some(mark),
        index: optional_decimal(&context["oraclePx"])?,
        best_bid: bid,
        best_ask: ask,
        turnover_24h_quote: optional_decimal(&context["dayNtlVlm"])?,
        volume_24h_base: optional_decimal(&context["dayBaseVlm"])?,
        change_24h_pct: change,
        funding: Some(Funding {
            instrument: instrument.clone(),
            rate: decimal(&context["funding"])?,
            interval_hours: 1.0,
            kind: FundingKind::Predicted,
            effective_time_ms: next_hour,
            next_funding_ms: Some(next_hour),
            source: SOURCE.to_owned(),
            as_of_ms: now_ms,
        }),
        open_interest: Some(OpenInterest {
            instrument: instrument.clone(),
            base_quantity: oi,
            notional_usd: oi.checked_mul(mark).ok_or(MarketError::Unavailable)?,
            mark_price: Some(mark),
            source: SOURCE.to_owned(),
            as_of_ms: now_ms,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        binance_ticker::goldens::{self, Fixed},
        snapshot_fixtures,
    };

    /// Replays the Python goldens through a local info endpoint.
    #[tokio::test]
    async fn replays_python_goldens() {
        for (name, case) in snapshot_fixtures::cases("hyperliquid") {
            let (base, server) = snapshot_fixtures::serve(&case).await;
            let ticker = HyperliquidTicker::new(
                HyperliquidTickerEndpoints { rest: base },
                Arc::new(Fixed(case["now_ms"].as_u64().unwrap())),
            )
            .unwrap();
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            goldens::check(&name, &case, ticker.snapshot(&instrument).await);
            server.abort();
        }
    }

    /// Finds main-dex and builder-dex coins and rejects others.
    #[test]
    fn finds_asset_contexts() {
        let reply = json!([
            {"universe": [{"name": "BTC"}, {"name": "xyz:TSLA"}, {"name": "GOLD"}]},
            [{"markPx": "1"}, {"markPx": "2"}, {"markPx": "3"}]
        ]);
        assert_eq!(asset_context(&reply, "BTC").unwrap()["markPx"], "1");
        assert_eq!(asset_context(&reply, "xyz:TSLA").unwrap()["markPx"], "2");
        assert_eq!(asset_context(&reply, "flx:GOLD").unwrap()["markPx"], "3");
        assert!(matches!(
            asset_context(&reply, "ETH"),
            Err(MarketError::InvalidRequest(_))
        ));
    }

    /// Rejects other venues and market types before any request.
    #[tokio::test]
    async fn rejects_other_markets() {
        let ticker = HyperliquidTicker::new(
            HyperliquidTickerEndpoints {
                rest: "http://127.0.0.1:9".into(),
            },
            Arc::new(Fixed(0)),
        )
        .unwrap();
        for id in ["hyperliquid:spot:BTC", "binance:perp:BTCUSDT"] {
            let instrument: Instrument = id.parse().unwrap();
            assert!(matches!(
                ticker.snapshot(&instrument).await,
                Err(MarketError::InvalidRequest(_))
            ));
        }
    }
}
