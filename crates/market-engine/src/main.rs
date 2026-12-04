// SPDX-License-Identifier: AGPL-3.0-only
//! Composition root for the local, read-only Rust migration server.
//!
//! `JOSEPH_RUST_TERMINAL_DIR` names the build of the Rust/Wasm Terminal
//! (`tools/build-terminal-app.sh`); when set, it is served under `/terminal/`.

use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{
    BookPort, BookRouter, BookSettings, Clock, Market, MarketDataPort, MarketRouter,
};
use joseph_market_engine::{
    SystemClock,
    api::{
        V1Options,
        auth::{AuthPolicy, Authenticator, StaticTokens},
        instruments::{CatalogDirectory, InstrumentDirectory, Listing, StaticDirectory},
    },
    cache::{CachedMarketData, RawBasis},
    fixture::FixtureFeed,
    router_with, with_binance_spot_overview, with_nifty_overview, with_rust_terminal,
};
use joseph_market_feeds::{
    Binance, BinanceBook, BinanceBookEndpoints, BinanceEndpoints, Bitget, BitgetEndpoints, Bybit,
    BybitBook, BybitEndpoints, Coinbase, CoinbaseEndpoints, Deriv, DerivEndpoints, Hyperliquid,
    HyperliquidEndpoints, Kraken, KrakenEndpoints, Lighter, LighterEndpoints, Mexc, MexcEndpoints,
    Okx, OkxEndpoints,
    alpaca::{Alpaca, AlpacaConfig, AlpacaEndpoints},
    coinbase::DEFAULT_POLL_INTERVAL,
    credentials::Secret,
    fred::{Fred, FredEndpoints},
    fugle::{self, Fugle, FugleEndpoints},
    lighter,
    overview::BinanceSpotOverview,
    treasury::{Treasury, TreasuryEndpoints},
    twse::{TaiwanEndpoints, TaiwanExchange},
    upstox::NiftyOverview,
};
use joseph_market_store::{CatalogEntry, InstrumentCatalog, SqlStore};
use std::{env, error::Error, net::SocketAddr, path::PathBuf, sync::Arc};

/// Venues served in live mode when `JOSEPH_RUST_VENUES` is unset.
const DEFAULT_VENUES: &str = "binance,bybit,okx,coinbase,kraken,hyperliquid";
/// Python-derived Binance catalog served by the fixture source.
const FIXTURE_INSTRUMENTS: &str = include_str!("../fixtures/v1/instruments-catalog.json");

/// Runs the migration server with the configured bind address, data source and Wasm paths.
/// Invalid configuration, setup and listener errors cause a nonzero exit.
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let bind: SocketAddr = env::var("JOSEPH_RUST_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8040".into())
        .parse()?;
    let wasm_dir = env::var_os("JOSEPH_RUST_WASM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/terminal-web"));
    let enable_overview = env::var("JOSEPH_RUST_SPOT_OVERVIEW").as_deref() == Ok("true");
    let member_file = nonempty_path("JOSEPH_NIFTY500_MEMBERS");
    let token_file = nonempty_path("JOSEPH_UPSTOX_TOKEN_FILE");
    let nifty = match (member_file, token_file) {
        (Some(members), Some(token)) => Some((members, token)),
        (None, None) => None,
        _ => {
            return Err(
                "configure both the NIFTY 500 membership file and Upstox token file".into(),
            );
        }
    };
    if (enable_overview || nifty.is_some()) && !bind.ip().is_loopback() {
        return Err("licensed Rust overview feeds must listen on loopback".into());
    }
    let mut overview = None;
    let mut books = None;
    let mut venues = vec![Venue::Binance];
    let (clock, provider, fixture): (Arc<dyn Clock>, Arc<dyn MarketDataPort>, bool) =
        match env::var("JOSEPH_RUST_SOURCE")
            .as_deref()
            .unwrap_or("fixture")
        {
            "fixture" => {
                if enable_overview || nifty.is_some() {
                    return Err("live overview feeds require JOSEPH_RUST_SOURCE=binance".into());
                }
                let fixtures = Arc::new(FixtureFeed::new());
                (fixtures.clone(), fixtures, true)
            }
            // `binance` predates the other venues and remains an alias of `live`.
            "binance" | "live" => {
                let clock: Arc<dyn Clock> = Arc::new(SystemClock);
                let binance = Arc::new(Binance::new(BinanceEndpoints::default(), clock.clone())?);
                if enable_overview {
                    overview = Some(Arc::new(BinanceSpotOverview::new(binance.clone())));
                }
                let list = env::var("JOSEPH_RUST_VENUES").unwrap_or_else(|_| DEFAULT_VENUES.into());
                let (router, routed) = live_router(&list, binance, clock.clone())?;
                venues = routed;
                books = Some(live_books(&list, clock.clone())?);
                (clock, Arc::new(router), false)
            }
            _ => return Err("JOSEPH_RUST_SOURCE must be fixture, binance or live".into()),
        };
    let store = match env::var("JOSEPH_RUST_DATABASE_URL") {
        Ok(url) if !url.is_empty() => {
            let store = SqlStore::connect(&url).await?;
            store.migrate().await?;
            Some(Arc::new(store))
        }
        _ => None,
    };
    let provider: Arc<dyn MarketDataPort> = match &store {
        Some(store) => Arc::new(CachedMarketData::new(
            provider,
            store.clone(),
            Arc::new(RawBasis),
            clock.clone(),
        )),
        None => provider,
    };
    let options = V1Options {
        venues,
        auth: auth_policy()?,
        instruments: instrument_directory(store.as_ref(), fixture).await?,
        stale_after_ms: match env::var("JOSEPH_RUST_SNAPSHOT_STALE_AFTER_MS") {
            Ok(value) => value.parse()?,
            Err(_) => joseph_market_engine::api::DEFAULT_STALE_AFTER_MS,
        },
        ..V1Options::default()
    };
    let mut market = Market::new(provider, clock.clone());
    if let Some(books) = books {
        market = market.with_books(Arc::new(books), BookSettings::default());
    }
    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!(
        "Joseph Rust migration server listening at {}",
        listener.local_addr()?
    );
    let mut app = router_with(market, clock.clone(), wasm_dir, fixture, options);
    if let Some(overview) = overview {
        app = with_binance_spot_overview(app, overview);
    }
    if let Some(dir) = nonempty_path("JOSEPH_RUST_TERMINAL_DIR") {
        app = with_rust_terminal(app, dir);
    }
    if let Some((members, token)) = nifty {
        app = with_nifty_overview(app, Arc::new(NiftyOverview::new(members, token, clock)?));
    }
    axum::serve(listener, app).await?;
    Ok(())
}

/// Routes each venue in the comma-separated `venues` list to its public
/// adapter, reusing `binance` and timestamping data with `clock`. Returns the
/// router and the venues in list order, or an error for an unknown,
/// duplicate or empty list entry.
fn live_router(
    venues: &str,
    binance: Arc<Binance>,
    clock: Arc<dyn Clock>,
) -> Result<(MarketRouter, Vec<Venue>), Box<dyn Error>> {
    let mut router = MarketRouter::new();
    let mut shared = SharedSources::default();
    let mut seen = Vec::new();
    for name in venues.split(',').map(str::trim) {
        let venue: Venue = name
            .parse()
            .map_err(|_| format!("JOSEPH_RUST_VENUES lists unknown venue {name:?}"))?;
        if seen.contains(&venue) {
            return Err(format!("JOSEPH_RUST_VENUES lists {name} twice").into());
        }
        seen.push(venue);
        let routes: Vec<(MarketType, Arc<dyn MarketDataPort>)> = match venue {
            Venue::Binance => vec![
                (MarketType::Spot, binance.clone()),
                (MarketType::Perp, binance.clone()),
            ],
            Venue::Bybit => {
                let bybit = Arc::new(Bybit::new(BybitEndpoints::default(), clock.clone())?);
                vec![(MarketType::Spot, bybit.clone()), (MarketType::Perp, bybit)]
            }
            Venue::Okx => {
                let okx = Arc::new(Okx::new(OkxEndpoints::default(), clock.clone())?);
                vec![(MarketType::Spot, okx.clone()), (MarketType::Perp, okx)]
            }
            Venue::Coinbase => vec![(
                MarketType::Spot,
                Arc::new(Coinbase::new(
                    CoinbaseEndpoints::default(),
                    clock.clone(),
                    DEFAULT_POLL_INTERVAL,
                )?),
            )],
            Venue::Kraken => vec![(
                MarketType::Spot,
                Arc::new(Kraken::new(KrakenEndpoints::default(), clock.clone())?),
            )],
            Venue::Hyperliquid => vec![(
                MarketType::Perp,
                Arc::new(Hyperliquid::new(
                    HyperliquidEndpoints::default(),
                    clock.clone(),
                )?),
            )],
            Venue::Bitget => {
                let bitget = Arc::new(Bitget::new(BitgetEndpoints::default(), clock.clone())?);
                vec![
                    (MarketType::Spot, bitget.clone()),
                    (MarketType::Perp, bitget),
                ]
            }
            Venue::Deriv => vec![(
                MarketType::Spot,
                Arc::new(Deriv::new(DerivEndpoints::default(), clock.clone())?),
            )],
            Venue::Mexc => vec![(
                MarketType::Perp,
                Arc::new(Mexc::new(MexcEndpoints::default(), clock.clone())?),
            )],
            Venue::Lighter => vec![(
                MarketType::Perp,
                Arc::new(Lighter::new(
                    LighterEndpoints::default(),
                    clock.clone(),
                    lighter::DEFAULT_POLL_INTERVAL,
                )?),
            )],
            Venue::Twse | Venue::Tpex => {
                let taiwan = shared.taiwan(&clock)?;
                vec![
                    (MarketType::Stock, taiwan.clone()),
                    (MarketType::Etf, taiwan),
                ]
            }
            Venue::Nasdaq | Venue::Nyse | Venue::Cboe => {
                let alpaca = shared.alpaca(&clock)?;
                vec![
                    (MarketType::Stock, alpaca.clone()),
                    (MarketType::Etf, alpaca),
                ]
            }
            Venue::Treasury => vec![(MarketType::Rate, shared.treasury(&clock)?)],
            _ => return Err(format!("the Rust slice has no live adapter for {venue}").into()),
        };
        for (market_type, provider) in routes {
            router = router.route(venue, market_type, provider);
        }
    }
    Ok((router, seen))
}

/// Builds the bearer-token policy from `JOSEPH_RUST_DEV_TOKENS` and
/// `JOSEPH_RUST_REQUIRE_AUTH`; requiring authentication without tokens is
/// a configuration error.
fn auth_policy() -> Result<AuthPolicy, Box<dyn Error>> {
    let tokens = StaticTokens::parse(&env::var("JOSEPH_RUST_DEV_TOKENS").unwrap_or_default())
        .map_err(|_| "JOSEPH_RUST_DEV_TOKENS entries must be token:tenant:user")?;
    let required = env::var("JOSEPH_RUST_REQUIRE_AUTH").as_deref() == Ok("true");
    if required && !tokens.enabled() {
        return Err("JOSEPH_RUST_REQUIRE_AUTH=true needs JOSEPH_RUST_DEV_TOKENS".into());
    }
    Ok(AuthPolicy {
        authenticator: Arc::new(tokens),
        required,
    })
}

/// Loads the instrument catalog: the contract `InstrumentList` named by
/// `JOSEPH_RUST_INSTRUMENTS_FILE`, else the embedded catalog in `fixture`
/// mode. With a `store` the listings replace each venue's cached rows and
/// the directory reads the cache; otherwise they are served from memory.
async fn instrument_directory(
    store: Option<&Arc<SqlStore>>,
    fixture: bool,
) -> Result<Arc<dyn InstrumentDirectory>, Box<dyn Error>> {
    let seed = match nonempty_path("JOSEPH_RUST_INSTRUMENTS_FILE") {
        Some(path) => Some(Listing::parse_list(
            &tokio::fs::read_to_string(path).await?,
        )?),
        None if fixture => Some(Listing::parse_list(FIXTURE_INSTRUMENTS)?),
        None => None,
    };
    let Some(store) = store else {
        return Ok(Arc::new(StaticDirectory::new(seed.unwrap_or_default())));
    };
    if let Some(listings) = seed {
        let mut by_venue: Vec<(Venue, Vec<CatalogEntry>)> = Vec::new();
        for listing in listings {
            let venue = listing.instrument.venue();
            let entry = CatalogEntry::from_contract(listing.body)?;
            match by_venue.iter_mut().find(|(known, _)| *known == venue) {
                Some((_, entries)) => entries.push(entry),
                None => by_venue.push((venue, vec![entry])),
            }
        }
        for (venue, entries) in by_venue {
            store.replace_venue(venue, &entries).await?;
        }
    }
    let catalog: Arc<dyn InstrumentCatalog> = store.clone();
    Ok(Arc::new(CatalogDirectory::new(catalog)))
}

/// Routes the order books of each venue in the comma-separated, already
/// validated `venues` list that has a book adapter, timestamping data with
/// `clock`. Venues without one are left out.
fn live_books(venues: &str, clock: Arc<dyn Clock>) -> Result<BookRouter, Box<dyn Error>> {
    let mut books = BookRouter::new();
    for name in venues.split(',').map(str::trim) {
        let venue: Venue = name
            .parse()
            .map_err(|_| format!("unknown venue {name:?}"))?;
        let routes: Vec<(MarketType, Arc<dyn BookPort>)> = match venue {
            Venue::Binance => {
                let binance = Arc::new(BinanceBook::new(
                    BinanceBookEndpoints::default(),
                    clock.clone(),
                )?);
                vec![
                    (MarketType::Spot, binance.clone()),
                    (MarketType::Perp, binance),
                ]
            }
            Venue::Bybit => {
                let bybit = Arc::new(BybitBook::new(BybitEndpoints::default(), clock.clone())?);
                vec![(MarketType::Spot, bybit.clone()), (MarketType::Perp, bybit)]
            }
            Venue::Hyperliquid => vec![(
                MarketType::Perp,
                Arc::new(Hyperliquid::new(
                    HyperliquidEndpoints::default(),
                    clock.clone(),
                )?),
            )],
            _ => Vec::new(),
        };
        for (market_type, provider) in routes {
            books = books.route(venue, market_type, provider);
        }
    }
    Ok(books)
}

/// Equity and rate providers that serve several venues, built on first use.
/// Credentials are optional: a provider without them is routed and reports
/// its venue unavailable instead of failing startup.
#[derive(Default)]
struct SharedSources {
    /// Fugle or the official TWSE/TPEx reports, for both Taiwan venues.
    taiwan: Option<Arc<dyn MarketDataPort>>,
    /// Alpaca, for the Nasdaq, NYSE and Cboe BZX listings.
    alpaca: Option<Arc<dyn MarketDataPort>>,
    /// Treasury yield curves with the optional FRED series.
    treasury: Option<Arc<dyn MarketDataPort>>,
}

impl SharedSources {
    /// Returns the Taiwan provider chosen by `JOSEPH_TW_DATA_SOURCE` (`twse`
    /// by default or `fugle`), timestamping data with `clock`.
    fn taiwan(
        &mut self,
        clock: &Arc<dyn Clock>,
    ) -> Result<Arc<dyn MarketDataPort>, Box<dyn Error>> {
        if let Some(taiwan) = &self.taiwan {
            return Ok(taiwan.clone());
        }
        let choice = env::var("JOSEPH_TW_DATA_SOURCE").unwrap_or_default();
        let taiwan: Arc<dyn MarketDataPort> = match choice.trim().to_ascii_lowercase().as_str() {
            "" | "twse" => Arc::new(TaiwanExchange::new(
                TaiwanEndpoints::default(),
                clock.clone(),
            )?),
            "fugle" => Arc::new(Fugle::new(
                FugleEndpoints::default(),
                Secret::from_env("JOSEPH_FUGLE_API_KEY"),
                fugle::adjusted_daily_setting(
                    env::var("JOSEPH_FUGLE_ADJUSTED_DAILY").ok().as_deref(),
                ),
                clock.clone(),
            )?),
            _ => return Err("JOSEPH_TW_DATA_SOURCE must be twse or fugle".into()),
        };
        self.taiwan = Some(taiwan.clone());
        Ok(taiwan)
    }

    /// Returns the Alpaca provider configured by `JOSEPH_ALPACA_*`.
    fn alpaca(
        &mut self,
        clock: &Arc<dyn Clock>,
    ) -> Result<Arc<dyn MarketDataPort>, Box<dyn Error>> {
        if let Some(alpaca) = &self.alpaca {
            return Ok(alpaca.clone());
        }
        let config = AlpacaConfig::from_lookup(|name| env::var(name).ok())?;
        let alpaca: Arc<dyn MarketDataPort> = Arc::new(Alpaca::new(
            AlpacaEndpoints::default(),
            config,
            clock.clone(),
        )?);
        self.alpaca = Some(alpaca.clone());
        Ok(alpaca)
    }

    /// Returns the Treasury provider, serving FRED series with `JOSEPH_FRED_API_KEY`.
    fn treasury(
        &mut self,
        clock: &Arc<dyn Clock>,
    ) -> Result<Arc<dyn MarketDataPort>, Box<dyn Error>> {
        if let Some(treasury) = &self.treasury {
            return Ok(treasury.clone());
        }
        let fred = Fred::new(
            FredEndpoints::default(),
            Secret::from_env("JOSEPH_FRED_API_KEY"),
            clock.clone(),
        )?;
        let treasury: Arc<dyn MarketDataPort> = Arc::new(Treasury::new(
            TreasuryEndpoints::default(),
            Some(fred),
            clock.clone(),
        )?);
        self.treasury = Some(treasury.clone());
        Ok(treasury)
    }
}

/// Interprets the nonempty value of environment variable `name` as a file path.
fn nonempty_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
