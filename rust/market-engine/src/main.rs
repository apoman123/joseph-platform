// SPDX-License-Identifier: AGPL-3.0-only
//! Composition root for the local, read-only Rust migration server.

use joseph_market_core::{Clock, Market, MarketDataPort};
use joseph_market_engine::{
    SystemClock, fixture::FixtureFeed, router, with_binance_spot_overview, with_nifty_overview,
};
use joseph_market_feeds::{
    Binance, BinanceEndpoints, overview::BinanceSpotOverview, upstox::NiftyOverview,
};
use std::{env, error::Error, net::SocketAddr, path::PathBuf, sync::Arc};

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
            "binance" => {
                let clock = Arc::new(SystemClock);
                let binance = Arc::new(Binance::new(BinanceEndpoints::default(), clock.clone())?);
                if enable_overview {
                    overview = Some(Arc::new(BinanceSpotOverview::new(binance.clone())));
                }
                (clock, binance, false)
            }
            _ => return Err("JOSEPH_RUST_SOURCE must be fixture or binance".into()),
        };
    let market = Market::new(provider, clock.clone());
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

/// Interprets the nonempty value of environment variable `name` as a file path.
fn nonempty_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
