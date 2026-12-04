// SPDX-License-Identifier: AGPL-3.0-only
//! Composition root for the local, read-only Rust migration server.

use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, Market, MarketDataPort, MarketRouter};
use joseph_market_engine::{
    SystemClock,
    api::{
        V1Options,
        auth::{AuthPolicy, Authenticator, StaticTokens},
        instruments::{CatalogDirectory, InstrumentDirectory, Listing, StaticDirectory},
    },
    cache::{CachedMarketData, RawBasis},
    fixture::FixtureFeed,
    router_with, with_binance_spot_overview, with_nifty_overview,
};
use joseph_market_feeds::{
    Binance, BinanceEndpoints, Bybit, BybitEndpoints, Coinbase, CoinbaseEndpoints, Kraken,
    KrakenEndpoints, Okx, OkxEndpoints, coinbase::DEFAULT_POLL_INTERVAL,
    overview::BinanceSpotOverview, upstox::NiftyOverview,
};
use joseph_market_store::{CatalogEntry, InstrumentCatalog, SqlStore};
use std::{env, error::Error, net::SocketAddr, path::PathBuf, sync::Arc};

/// Venues served in live mode when `JOSEPH_RUST_VENUES` is unset.
const DEFAULT_VENUES: &str = "binance,bybit,okx,coinbase,kraken";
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
    let market = Market::new(provider, clock.clone());
    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!(
        "Joseph Rust migration server listening at {}",
        listener.local_addr()?
    );
    let mut app = router_with(market, clock.clone(), wasm_dir, fixture, options);
    if let Some(overview) = overview {
        app = with_binance_spot_overview(app, overview);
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

/// Interprets the nonempty value of environment variable `name` as a file path.
fn nonempty_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
