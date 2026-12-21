// SPDX-License-Identifier: MIT
//! Market intelligence: the six US-markets operations the OpenAPI
//! contract lists beyond the migration slice — the licensed news feed
//! and sentiment verdict (Marketaux), the option chain and the
//! unusual-activity screen (Alpaca), the extended-hours prices
//! (Alpaca) and the single-call Bitcoin pulse (Binance quote plus the
//! CoinGecko global summary).
//!
//! The module is self-contained: every provider sits behind a port
//! trait ([`news::NewsHttp`], [`alpaca::AlpacaHttp`],
//! [`pulse::GlobalMarkets`]) so the fixture tests drive canned replies
//! exactly like the Python service's mocked transports, and the live
//! reqwest clients ([`news::MarketauxHttpLive`],
//! [`alpaca::AlpacaHttpLive`]) sit behind the same seams.
//! [`MarketIntel::from_env`] mirrors the Python composition: the news
//! client reads `JOSEPH_MARKETAUX_API_KEY` and
//! `JOSEPH_MARKETAUX_DAILY_BUDGET`; the US reads need both
//! `JOSEPH_ALPACA_KEY_ID` and `JOSEPH_ALPACA_SECRET_KEY` (plus
//! `JOSEPH_ALPACA_FEED`), and answer the venue 503 without them.
//!
//! Routes:
//!
//! ```text
//! GET /v1/news                        GET /v1/news/sentiment
//! GET /v1/options/chain               GET /v1/options/unusual-activity
//! GET /v1/overview/bitcoin-pulse      GET /v1/quotes/extended-hours
//! ```

pub mod alpaca;
pub mod coins;
pub mod extended_hours;
pub mod models;
pub mod news;
pub mod num;
pub mod options;
pub mod pulse;
pub mod routes;
pub mod us_markets;

use alpaca::{AlpacaFeed, AlpacaHttpLive};
use joseph_market_core::Clock;
use news::{MarketauxHttpLive, NewsClient, NewsConfig};
use pulse::GlobalMarkets;
use std::sync::Arc;
use us_markets::UsMarketsService;

pub use routes::routes;

/// The market-intel wiring of the v1 services: each part is optional
/// and degrades the way the Python service degrades without its
/// credentials.
pub struct MarketIntel {
    /// Licensed news client; an unconfigured token answers the 503
    /// naming `JOSEPH_MARKETAUX_API_KEY`.
    pub news: Option<Arc<NewsClient>>,
    /// Alpaca US options and extended-hours reads; `None` answers the
    /// 503 naming the US exchange venues and the Alpaca keys.
    pub us_markets: Option<Arc<UsMarketsService>>,
    /// CoinGecko global summary behind the Bitcoin pulse; `None` is the
    /// disabled source and degrades the pulse to `UNKNOWN`.
    pub coins: Option<Arc<dyn GlobalMarkets>>,
}

impl MarketIntel {
    /// Binds the three parts.
    pub fn new(
        news: Option<Arc<NewsClient>>,
        us_markets: Option<Arc<UsMarketsService>>,
        coins: Option<Arc<dyn GlobalMarkets>>,
    ) -> Self {
        Self {
            news,
            us_markets,
            coins,
        }
    }

    /// Mirrors the Python composition from the environment: the news
    /// client always exists (an absent token answers its 503), the US
    /// reads exist when both Alpaca keys are set, and the CoinGecko
    /// global source stays for the parent to wire (the crate's
    /// groups CoinGecko source serves coin markets, not the global
    /// summary).
    ///
    /// # Errors
    ///
    /// Returns an invalid-request error for a malformed
    /// `JOSEPH_MARKETAUX_DAILY_BUDGET` or `JOSEPH_ALPACA_FEED`.
    pub fn from_env(clock: Arc<dyn Clock>) -> Result<Self, joseph_market_core::MarketError> {
        let news_config = NewsConfig::from_env()?;
        let news = NewsClient::new(
            news_config,
            Arc::new(MarketauxHttpLive::new()),
            clock.clone(),
        );
        let key_id = env_nonempty("JOSEPH_ALPACA_KEY_ID");
        let secret_key = env_nonempty("JOSEPH_ALPACA_SECRET_KEY");
        let us_markets = match (key_id, secret_key) {
            (Some(key_id), Some(secret_key)) => {
                let feed = AlpacaFeed::parse(&env_default("JOSEPH_ALPACA_FEED", "iex")).map_err(
                    |message| {
                        joseph_market_core::MarketError::InvalidRequest(Box::leak(
                            message.into_boxed_str(),
                        ))
                    },
                )?;
                Some(Arc::new(UsMarketsService::new(
                    Arc::new(AlpacaHttpLive::new(key_id, secret_key)),
                    clock,
                    feed,
                )))
            }
            _ => None,
        };
        Ok(Self {
            news: Some(Arc::new(news)),
            us_markets,
            coins: None,
        })
    }
}

/// Returns the non-empty environment variable, or `None`.
fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Returns the environment variable or its default.
fn env_default(name: &str, default: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.to_owned())
}
