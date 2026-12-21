// SPDX-License-Identifier: MIT
//! Periodic refresh of the instrument catalog from the venues, as the
//! Python Market service's instrument registry keeps its catalog current.
//!
//! The Python registry wakes every 60 seconds and lists each venue whose
//! adapter cache is older than five minutes (`INSTRUMENT_TTL_MS`) or whose
//! last listing failed, with a 20-second limit per venue. The
//! [`CatalogRefresher`] follows the same cadence: a venue that answers
//! replaces its rows in the catalog, a venue that fails keeps its previous
//! rows and is retried on the next tick. Rows whose instrument ID lies
//! outside the contract alphabet (Binance lists perpetuals named in
//! Chinese characters) are skipped and named on stderr, like a saved
//! instruments file. The catalog seeded at startup (the instruments file or
//! the store's cache) is served until a venue's first listing replaces it.

use crate::api::instruments::{InstrumentDirectory, Listing};
use futures_util::future::{BoxFuture, join_all};
use joseph_contracts::Venue;
use joseph_market_core::{Clock, MarketError};
use joseph_market_feeds::listings::{
    self, BinanceListing, BitgetListing, BybitListing, CoinbaseListing, DerivListing,
    DirectoryListing, HyperliquidListing, KrakenListing, LighterListing, MexcListing, OkxListing,
    TpexListing, TreasuryListing, TwseListing, VenueListing,
};
use joseph_market_store::{CatalogEntry, InstrumentCatalog};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::task::JoinHandle;

/// Interval between refresh rounds, as the Python registry's maintenance.
pub const DEFAULT_TICK: Duration = Duration::from_secs(60);
/// Age after which a venue's listing is fetched again, as Python's
/// `INSTRUMENT_TTL_MS`.
pub const LISTING_TTL_MS: u64 = 300_000;
/// Longest wait for one venue's listing, as Python's registry allows.
pub const LISTING_TIMEOUT: Duration = Duration::from_secs(20);

/// Destination of refreshed listings.
pub trait CatalogSink: Send + Sync {
    /// Replaces every row of `venue` with `listings`, or returns a message.
    fn replace_venue(
        &self,
        venue: Venue,
        listings: Vec<Listing>,
    ) -> BoxFuture<'_, Result<(), String>>;
}

/// In-memory directory whose venues can be replaced, used when no store is
/// configured.
#[derive(Default)]
pub struct SharedDirectory {
    /// Every listing, grouped by venue in load order.
    listings: RwLock<Vec<Listing>>,
}

impl SharedDirectory {
    /// Creates a directory serving the seed `listings`.
    pub fn new(listings: Vec<Listing>) -> Self {
        Self {
            listings: RwLock::new(listings),
        }
    }
}

impl InstrumentDirectory for SharedDirectory {
    /// Returns the listings matching `venue`.
    fn listings(&self, venue: Option<Venue>) -> BoxFuture<'_, Result<Vec<Listing>, MarketError>> {
        let rows = self
            .listings
            .read()
            .expect("catalog lock is never poisoned")
            .iter()
            .filter(|row| venue.is_none_or(|venue| row.instrument.venue() == venue))
            .cloned()
            .collect();
        Box::pin(async move { Ok(rows) })
    }
}

impl CatalogSink for SharedDirectory {
    /// Swaps the rows of `venue` for `listings` at once.
    fn replace_venue(
        &self,
        venue: Venue,
        listings: Vec<Listing>,
    ) -> BoxFuture<'_, Result<(), String>> {
        {
            let mut rows = self
                .listings
                .write()
                .expect("catalog lock is never poisoned");
            rows.retain(|row| row.instrument.venue() != venue);
            rows.extend(listings);
        }
        Box::pin(async { Ok(()) })
    }
}

/// Sink writing refreshed listings to the market-store catalog cache.
pub struct StoreSink(pub Arc<dyn InstrumentCatalog>);

impl CatalogSink for StoreSink {
    /// Replaces the cached rows of `venue` in one transaction.
    fn replace_venue(
        &self,
        venue: Venue,
        listings: Vec<Listing>,
    ) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let entries = listings
                .into_iter()
                .map(|listing| CatalogEntry::from_contract(listing.body))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|err| err.to_string())?;
            self.0
                .replace_venue(venue, &entries)
                .await
                .map(|_| ())
                .map_err(|err| err.to_string())
        })
    }
}

/// The last discovery error of each venue, as Python's `registry.errors`
/// is: the refresher records it, the venue listings merge it into their
/// health, and a successful listing clears it.
#[derive(Default)]
pub struct CatalogErrors {
    /// Last error message per venue whose listing failed.
    errors: Mutex<HashMap<Venue, String>>,
}

impl CatalogErrors {
    /// Records the `venue` listing failure with `message`.
    pub fn record(&self, venue: Venue, message: String) {
        self.errors
            .lock()
            .expect("catalog errors lock is never poisoned")
            .insert(venue, message);
    }

    /// Clears the `venue` error after its listing succeeds.
    pub fn clear(&self, venue: Venue) {
        self.errors
            .lock()
            .expect("catalog errors lock is never poisoned")
            .remove(&venue);
    }

    /// Returns the last error of `venue`, if its listing failed.
    pub fn get(&self, venue: Venue) -> Option<String> {
        self.errors
            .lock()
            .expect("catalog errors lock is never poisoned")
            .get(&venue)
            .cloned()
    }
}

/// Outcome of one venue in a refresh round.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Refreshed {
    /// The venue was listed: rows stored and the IDs skipped.
    Listed {
        /// Rows now in the catalog.
        rows: usize,
        /// Instrument IDs outside the contract alphabet.
        skipped: Vec<String>,
    },
    /// The venue failed; its previous rows stay.
    Failed(String),
}

/// Refreshes the catalog from the venues on Python's cadence.
pub struct CatalogRefresher {
    /// Listing of each enabled venue.
    sources: Vec<Arc<dyn VenueListing>>,
    /// Catalog receiving the listings.
    sink: Arc<dyn CatalogSink>,
    /// Clock deciding which listings are due.
    clock: Arc<dyn Clock>,
    /// Time of each venue's last successful listing.
    loaded_at: Mutex<HashMap<Venue, u64>>,
    /// Longest wait for one listing.
    timeout: Duration,
    /// Discovery errors shared with the venue listings.
    errors: Arc<CatalogErrors>,
}

impl CatalogRefresher {
    /// Refreshes `sink` from `sources`, deciding due listings with `clock`.
    pub fn new(
        sources: Vec<Arc<dyn VenueListing>>,
        sink: Arc<dyn CatalogSink>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            sources,
            sink,
            clock,
            loaded_at: Mutex::default(),
            timeout: LISTING_TIMEOUT,
            errors: Arc::new(CatalogErrors::default()),
        }
    }

    /// Returns the refresher waiting at most `timeout` for one listing.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Returns the refresher recording its discovery errors into `errors`,
    /// the handle the venue listings merge into their health.
    #[must_use]
    pub fn with_errors(mut self, errors: Arc<CatalogErrors>) -> Self {
        self.errors = errors;
        self
    }

    /// Returns whether `venue` is due at `now_ms`: never listed, or listed
    /// more than [`LISTING_TTL_MS`] ago.
    fn due(&self, venue: Venue, now_ms: u64) -> bool {
        self.loaded_at
            .lock()
            .expect("refresh state lock is never poisoned")
            .get(&venue)
            .is_none_or(|at| now_ms.saturating_sub(*at) > LISTING_TTL_MS)
    }

    /// Lists every due venue concurrently and replaces its rows; returns
    /// each listed venue's outcome.
    pub async fn refresh_due(&self) -> Vec<(Venue, Refreshed)> {
        let now = self.clock.now_ms();
        let due: Vec<&Arc<dyn VenueListing>> = self
            .sources
            .iter()
            .filter(|source| self.due(source.venue(), now))
            .collect();
        join_all(due.into_iter().map(|source| async move {
            let venue = source.venue();
            (venue, self.refresh(source.as_ref(), now).await)
        }))
        .await
    }

    /// Lists `source` and stores its valid rows, recording success at `now_ms`.
    async fn refresh(&self, source: &dyn VenueListing, now_ms: u64) -> Refreshed {
        let venue = source.venue();
        let bodies = match tokio::time::timeout(self.timeout, source.list()).await {
            Ok(Ok(bodies)) => bodies,
            Ok(Err(err)) => return self.failed(venue, err.to_string()),
            Err(_) => {
                return self.failed(
                    venue,
                    format!("{venue} instrument discovery timed out; retrying"),
                );
            }
        };
        let mut rows = Vec::with_capacity(bodies.len());
        let mut skipped = Vec::new();
        for body in bodies {
            let id = body
                .get("instrument_id")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?")
                .to_owned();
            match Listing::from_contract(body) {
                Ok(listing) => rows.push(listing),
                Err(_) => skipped.push(id),
            }
        }
        if !skipped.is_empty() {
            eprintln!(
                "skipped {} {venue} instruments that are not contract instruments: {}",
                skipped.len(),
                skipped.join(", ")
            );
        }
        let count = rows.len();
        if let Err(err) = self.sink.replace_venue(venue, rows).await {
            return self.failed(venue, format!("catalog write failed: {err}"));
        }
        self.errors.clear(venue);
        self.loaded_at
            .lock()
            .expect("refresh state lock is never poisoned")
            .insert(venue, now_ms);
        Refreshed::Listed {
            rows: count,
            skipped,
        }
    }

    /// Reports the failed listing of `venue` with `message`, recording it
    /// as the venue's discovery error until its next listing succeeds.
    fn failed(&self, venue: Venue, message: String) -> Refreshed {
        eprintln!("instrument refresh of {venue} failed: {message}");
        self.errors.record(venue, message.clone());
        Refreshed::Failed(message)
    }

    /// Refreshes at once and then every `tick` in the background.
    pub fn spawn(self: Arc<Self>, tick: Duration) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                interval.tick().await;
                self.refresh_due().await;
            }
        })
    }
}

/// Returns whether Python's `active_venues` enables the TWSE and TPEx
/// venues: only with Fugle as the configured data source
/// (`JOSEPH_TW_DATA_SOURCE`, blank meaning `twse`) and a configured Fugle
/// API key (`JOSEPH_FUGLE_API_KEY` or its `_FILE` path).
fn tw_enabled() -> bool {
    let choice = std::env::var("JOSEPH_TW_DATA_SOURCE").unwrap_or_else(|_| "fugle".into());
    let choice = choice.trim().to_ascii_lowercase();
    let choice = if choice.is_empty() {
        "twse"
    } else {
        choice.as_str()
    };
    choice == "fugle"
        && joseph_market_feeds::credentials::Secret::from_env("JOSEPH_FUGLE_API_KEY").is_some()
}

/// Returns the listing sources of the enabled `venues` that have one
/// (Binance USDⓈ-M and spot, Bitget, Bybit, OKX spot and USDT swaps,
/// Coinbase, Deriv, Kraken, Hyperliquid, Lighter, MEXC, the Nasdaq, NYSE
/// and Cboe directory listings and Treasury), on the venues' public
/// origins, stamping fetch times with `clock`. Treasury lists the
/// published tenors with no request, and the FRED series only with a
/// configured key, as the Python factory does. The three US venues share
/// one symbol-directory cache and list only with their Alpaca keys, as
/// Python's `active_venues` gating removes them without the keys. The
/// TWSE and TPEx listings join only with Fugle as the configured data
/// source and a configured Fugle key, as the same gating removes the two
/// exchanges without them.
pub fn live_sources(
    venues: &[Venue],
    clock: &Arc<dyn Clock>,
) -> Result<Vec<Arc<dyn VenueListing>>, MarketError> {
    let mut sources: Vec<Arc<dyn VenueListing>> = Vec::new();
    // The symbol directory shared by the US venues, built on first use.
    let mut us_directory: Option<Arc<listings::directory::DirectoryCache>> = None;
    for venue in venues {
        let clock = clock.clone();
        let source: Arc<dyn VenueListing> = match venue {
            Venue::Binance => Arc::new(
                BinanceListing::new(listings::binance::DEFAULT_ORIGIN, clock)?
                    .with_spot_origin(listings::binance::SPOT_ORIGIN),
            ),
            Venue::Bybit => Arc::new(BybitListing::new(listings::bybit::DEFAULT_ORIGIN, clock)?),
            Venue::Okx => Arc::new(OkxListing::new(listings::okx::DEFAULT_ORIGIN, clock)?),
            Venue::Coinbase => Arc::new(CoinbaseListing::new(
                listings::coinbase::DEFAULT_ORIGIN,
                clock,
            )?),
            Venue::Kraken => Arc::new(KrakenListing::new(listings::kraken::DEFAULT_ORIGIN, clock)?),
            Venue::Hyperliquid => Arc::new(HyperliquidListing::new(
                listings::hyperliquid::DEFAULT_ORIGIN,
                clock,
            )?),
            Venue::Bitget => Arc::new(BitgetListing::new(listings::bitget::DEFAULT_ORIGIN, clock)?),
            Venue::Deriv => Arc::new(DerivListing::new(listings::deriv::DEFAULT_WS_URL, clock)?),
            Venue::Lighter => Arc::new(LighterListing::new(
                listings::lighter::DEFAULT_ORIGIN,
                clock,
            )?),
            Venue::Mexc => Arc::new(MexcListing::new(listings::mexc::DEFAULT_ORIGIN, clock)?),
            Venue::Treasury => Arc::new(TreasuryListing::new(
                clock,
                joseph_market_feeds::credentials::Secret::from_env("JOSEPH_FRED_API_KEY").is_some(),
            )),
            Venue::Nasdaq | Venue::Nyse | Venue::Cboe => {
                // Python's `active_venues` removes the US venues without
                // their Alpaca keys; the directory files themselves are
                // public, so the keys are the whole gate.
                if joseph_market_feeds::credentials::Secret::from_env("JOSEPH_ALPACA_KEY_ID")
                    .is_none()
                    || joseph_market_feeds::credentials::Secret::from_env(
                        "JOSEPH_ALPACA_SECRET_KEY",
                    )
                    .is_none()
                {
                    continue;
                }
                let directory = match &us_directory {
                    Some(directory) => directory.clone(),
                    None => {
                        let directory = Arc::new(listings::directory::DirectoryCache::new(
                            listings::directory::DEFAULT_ORIGIN,
                            clock.clone(),
                        )?);
                        us_directory = Some(directory.clone());
                        directory
                    }
                };
                Arc::new(DirectoryListing::new(directory, *venue))
            }
            Venue::Twse | Venue::Tpex => {
                // Python's `active_venues` enables the two exchanges
                // only with Fugle as the configured data source and a
                // configured Fugle key; the official report endpoints
                // themselves are free, so the key is the whole gate.
                if !tw_enabled() {
                    continue;
                }
                if *venue == Venue::Twse {
                    Arc::new(TwseListing::new(listings::twse::DEFAULT_ORIGIN, clock)?)
                } else {
                    Arc::new(TpexListing::new(listings::tpex::DEFAULT_ORIGIN, clock)?)
                }
            }
            _ => continue,
        };
        sources.push(source);
    }
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// Clock reading a shared counter.
    struct TestClock(AtomicU64);

    impl Clock for TestClock {
        /// Returns the counter.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Venue answering scripted listings and counting requests.
    struct Scripted {
        /// Next reply.
        reply: Mutex<Result<Vec<Value>, MarketError>>,
        /// Listings requested.
        calls: AtomicUsize,
    }

    impl VenueListing for Scripted {
        /// Returns Kraken.
        fn venue(&self) -> Venue {
            Venue::Kraken
        }

        /// Returns the scripted reply.
        fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let reply = self.reply.lock().unwrap().clone();
            Box::pin(async move { reply })
        }
    }

    /// Returns a Kraken body of `id` with `tick`.
    fn body(id: &str, tick: &str) -> Value {
        json!({
            "instrument_id": format!("kraken:spot:{id}"),
            "key": {"canonical_base": "BTC"},
            "display_symbol": id,
            "status": "TRADING",
            "tick_size": tick,
            "as_of_ms": 1,
        })
    }

    /// Lists a due venue, waits out the five-minute cache, keeps the rows
    /// of a failed listing and skips IDs outside the contract alphabet.
    #[tokio::test]
    async fn refreshes_on_the_python_cadence() {
        let seed = Listing::from_contract(body("OLDUSD", "1")).unwrap();
        let directory = Arc::new(SharedDirectory::new(vec![seed]));
        let venue = Arc::new(Scripted {
            reply: Mutex::new(Ok(vec![body("XBTUSD", "0.1"), body("龙虾USD", "1")])),
            calls: AtomicUsize::new(0),
        });
        let clock = Arc::new(TestClock(AtomicU64::new(1_000)));
        let refresher =
            CatalogRefresher::new(vec![venue.clone()], directory.clone(), clock.clone());
        let outcome = refresher.refresh_due().await;
        assert_eq!(
            outcome,
            [(
                Venue::Kraken,
                Refreshed::Listed {
                    rows: 1,
                    skipped: vec!["kraken:spot:龙虾USD".into()]
                }
            )]
        );
        let ids = |rows: Vec<Listing>| -> Vec<String> {
            rows.iter().map(|row| row.instrument.to_string()).collect()
        };
        assert_eq!(
            ids(directory.listings(None).await.unwrap()),
            ["kraken:spot:XBTUSD"]
        );
        clock.0.store(1_000 + LISTING_TTL_MS, Ordering::SeqCst);
        assert!(refresher.refresh_due().await.is_empty());
        *venue.reply.lock().unwrap() = Err(MarketError::Unavailable);
        clock.0.store(1_001 + LISTING_TTL_MS, Ordering::SeqCst);
        assert!(matches!(
            refresher.refresh_due().await[0].1,
            Refreshed::Failed(_)
        ));
        assert_eq!(
            ids(directory.listings(None).await.unwrap()),
            ["kraken:spot:XBTUSD"]
        );
        // A failed venue is retried on the next round.
        *venue.reply.lock().unwrap() = Ok(vec![body("XBTUSD", "0.5")]);
        clock.0.store(2_000 + LISTING_TTL_MS, Ordering::SeqCst);
        refresher.refresh_due().await;
        let rows = directory.listings(Some(Venue::Kraken)).await.unwrap();
        assert_eq!(rows[0].body["tick_size"], "0.5");
        assert_eq!(venue.calls.load(Ordering::SeqCst), 3);
    }

    /// Discovery errors are recorded and cleared like Python's
    /// `registry.errors`: the shared `with_errors` handle is the one the
    /// venue listings merge into their health.
    #[tokio::test]
    async fn records_and_clears_discovery_errors() {
        let directory = Arc::new(SharedDirectory::new(Vec::new()));
        let venue = Arc::new(Scripted {
            reply: Mutex::new(Ok(vec![body("XBTUSD", "0.1")])),
            calls: AtomicUsize::new(0),
        });
        let clock = Arc::new(TestClock(AtomicU64::new(1_000)));
        let errors = Arc::new(CatalogErrors::default());
        let refresher = CatalogRefresher::new(vec![venue.clone()], directory, clock.clone())
            .with_errors(errors.clone());
        refresher.refresh_due().await;
        assert_eq!(errors.get(Venue::Kraken), None);
        *venue.reply.lock().unwrap() = Err(MarketError::Unavailable);
        clock.0.store(1_001 + LISTING_TTL_MS, Ordering::SeqCst);
        refresher.refresh_due().await;
        assert_eq!(
            errors.get(Venue::Kraken),
            Some("venue data unavailable".to_owned())
        );
        // A successful listing clears the error.
        *venue.reply.lock().unwrap() = Ok(vec![body("XBTUSD", "0.5")]);
        clock.0.store(2_001 + LISTING_TTL_MS, Ordering::SeqCst);
        refresher.refresh_due().await;
        assert_eq!(errors.get(Venue::Kraken), None);
    }
}
