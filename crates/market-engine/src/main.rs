// SPDX-License-Identifier: AGPL-3.0-only
//! Composition root for the local, read-only Rust migration server.

use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{
    BookPort, BookRouter, BookSettings, Clock, Market, MarketDataPort, MarketRouter,
};
use joseph_market_engine::{
    SystemClock, fixture::FixtureFeed, router, with_binance_spot_overview, with_nifty_overview,
};
use joseph_market_feeds::{
    Binance, BinanceBook, BinanceBookEndpoints, BinanceEndpoints, Bitget, BitgetEndpoints, Bybit,
    BybitBook, BybitEndpoints, Coinbase, CoinbaseEndpoints, Deriv, DerivEndpoints, Hyperliquid,
    HyperliquidEndpoints, Kraken, KrakenEndpoints, Lighter, LighterEndpoints, Mexc, MexcEndpoints,
    Okx, OkxEndpoints, coinbase::DEFAULT_POLL_INTERVAL, lighter, overview::BinanceSpotOverview,
    upstox::NiftyOverview,
};
use std::{env, error::Error, net::SocketAddr, path::PathBuf, sync::Arc};

/// Venues served in live mode when `JOSEPH_RUST_VENUES` is unset.
const DEFAULT_VENUES: &str = "binance,bybit,okx,coinbase,kraken,hyperliquid";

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
                let venues =
                    env::var("JOSEPH_RUST_VENUES").unwrap_or_else(|_| DEFAULT_VENUES.into());
                let router = live_router(&venues, binance, clock.clone())?;
                books = Some(live_books(&venues, clock.clone())?);
                (clock, Arc::new(router), false)
            }
            _ => return Err("JOSEPH_RUST_SOURCE must be fixture, binance or live".into()),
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
    let mut app = router(market, clock.clone(), wasm_dir, fixture);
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
/// adapter, reusing `binance` and timestamping data with `clock`. Returns an
/// error for an unknown, duplicate or empty list entry.
fn live_router(
    venues: &str,
    binance: Arc<Binance>,
    clock: Arc<dyn Clock>,
) -> Result<MarketRouter, Box<dyn Error>> {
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
            _ => return Err(format!("the Rust slice has no live adapter for {venue}").into()),
        };
        for (market_type, provider) in routes {
            router = router.route(venue, market_type, provider);
        }
    }
    Ok(router)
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

/// Interprets the nonempty value of environment variable `name` as a file path.
fn nonempty_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
