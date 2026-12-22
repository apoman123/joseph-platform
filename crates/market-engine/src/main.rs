// SPDX-License-Identifier: MIT
//! Composition root for the local, read-only Rust migration server.
//!
//! `JOSEPH_RUST_TERMINAL_DIR` names the build of the Rust/Wasm Terminal
//! (`tools/build-terminal-app.sh`); when set, it is served under `/terminal/`.
//!
//! `JOSEPH_YAHOO_ENABLED=true` opts in to Yahoo Finance (keyless, delayed;
//! Yahoo's terms allow personal, non-commercial use only). It then serves the
//! US stock routes when no Alpaca keys are configured, the `nse` venue, the
//! private S&P 500 board and, without the Upstox files, the NIFTY 500 board.
//! A configured credentialed source always wins over Yahoo.
//!
//! With `JOSEPH_RUST_DATABASE_URL` the candle cache also keeps recent closed
//! windows in memory, at most `JOSEPH_RUST_CANDLE_MEMORY_BARS` bars (250,000
//! by default; 0 turns the memory off).
//!
//! In live mode the instrument catalog (seeded from
//! `JOSEPH_RUST_INSTRUMENTS_FILE` or the store's cache) is refreshed from the
//! venues like the Python registry: every `JOSEPH_RUST_INSTRUMENT_REFRESH_S`
//! seconds (60 by default; 0 turns the refresh off) each venue listed more
//! than five minutes ago, or whose last listing failed, is listed again.

use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{
    Aggregated, BookPort, BookRouter, BookSettings, Clock, Market, MarketDataPort, MarketRouter,
    price_basis::BasisTracker,
    seconds::{SecondsBars, TradePort},
    snapshot::SnapshotPort,
};
use joseph_market_engine::{
    Choice, NiftyFeed, SystemClock,
    alerts::{self, AlertsHost, settings::AlertSettings},
    api::{
        V1Options,
        auth::{AuthPolicy, Authenticator, StaticTokens},
        fundamentals::FundamentalsService,
        instruments::{CatalogDirectory, InstrumentDirectory, Listing, StaticDirectory},
        venues::VenueStatusPort,
    },
    app_with,
    cache::{self, CachedMarketData, TrackedBasis},
    catalog::{self, CatalogErrors, CatalogRefresher, CatalogSink, SharedDirectory, StoreSink},
    choose, cors,
    demo::{self, DemoVenue},
    fixture::FixtureFeed,
    recorded_minutes::{MisRecorder, RecordedMinutes},
    recorder::{
        RecorderSettings, TradeRecorder, TradeVenue, parse_flag, recording_settings_note,
        trade_archive_url, trade_recording_enabled,
    },
    scripts::{self, ScriptsHost, ScriptsSettings, python::WorkerSettings},
    serving,
    venue_status::{LiveVenue, Tracked, VenueHealth},
    with_binance_spot_overview, with_nifty_overview, with_rust_terminal, with_sp500_overview,
};
use joseph_market_feeds::{
    Binance, BinanceBook, BinanceBookEndpoints, BinanceEndpoints, Bitget, BitgetEndpoints, Bybit,
    BybitBook, BybitEndpoints, Coinbase, CoinbaseEndpoints, Deriv, DerivEndpoints, Hyperliquid,
    HyperliquidEndpoints, Kraken, KrakenEndpoints, Lighter, LighterEndpoints, Mexc, MexcEndpoints,
    Okx, OkxEndpoints,
    alpaca::{Alpaca, AlpacaConfig, AlpacaEndpoints},
    binance_vision::BinanceVision,
    bitget_archive::BitgetArchive,
    coinbase::DEFAULT_POLL_INTERVAL,
    credentials::Secret,
    day_archive::DayArchive,
    fred::{Fred, FredEndpoints},
    fugle::{self, Fugle, FugleEndpoints},
    lighter,
    lighter_archive::LighterArchive,
    overview::BinanceSpotOverview,
    treasury::{Treasury, TreasuryEndpoints},
    twse::{TaiwanEndpoints, TaiwanExchange},
    upstox::NiftyOverview,
    yahoo::{Yahoo, YahooConfig, YahooEndpoints, overview::YahooOverview},
};
use joseph_market_store::{CatalogEntry, InstrumentCatalog, SqlStore, trade_archive::TradeArchive};
use std::{
    env,
    error::Error,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

/// The live router, its venues in list order, each venue's health with
/// its routed market types, the recordable venues' trade ports in list
/// order, and the MIS recorder the official TW path attached, when one
/// runs.
type LiveRoutes = (
    MarketRouter,
    Vec<Venue>,
    Vec<(Arc<VenueHealth>, Vec<MarketType>)>,
    Vec<(Venue, Arc<dyn TradePort>)>,
    Option<Arc<MisRecorder>>,
);

/// Venues served in live mode when `JOSEPH_RUST_VENUES` is unset.
const DEFAULT_VENUES: &str = "binance,bybit,okx,coinbase,kraken,hyperliquid";
/// Python-derived Binance catalog served by the fixture source.
const FIXTURE_INSTRUMENTS: &str = include_str!("../fixtures/v1/instruments-catalog.json");
/// The recordable venues' capability facts the Rust [`TradePort`] does not
/// expose — the Python recorder reads them from the adapters'
/// `market_data` capabilities: `(venue, trades_history, taker_volume)`.
/// Binance, Bitget and Lighter publish a REST trade history (48 hours,
/// 90 days and about 53 minutes respectively); Hyperliquid and MEXC
/// publish none. Only Binance's klines carry taker volume, so the other
/// venues' bars get the recorded true delta.
const RECORD_FACTS: [(Venue, bool, bool); 5] = [
    (Venue::Binance, true, true),
    (Venue::Bitget, true, false),
    (Venue::Hyperliquid, false, false),
    (Venue::Lighter, true, false),
    (Venue::Mexc, false, false),
];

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
    let yahoo_enabled = YahooConfig::from_lookup(|name| env::var(name).ok()).enabled;
    let nifty_choice = choose(nifty.is_some(), yahoo_enabled);
    if (enable_overview || nifty.is_some() || yahoo_enabled) && !bind.ip().is_loopback() {
        return Err("licensed and Yahoo Rust overview feeds must listen on loopback".into());
    }
    let mut overview = None;
    let mut yahoo_overview: Option<Arc<YahooOverview>> = None;
    let mut fundamentals_service: Option<Arc<FundamentalsService>> = None;
    let mut books = None;
    let mut tickers = Vec::new();
    let mut venues = vec![Venue::Binance];
    let mut demo_venue = None;
    let mut live_venues: Vec<Arc<dyn VenueStatusPort>> = Vec::new();
    // VenueHealth handles of the live venues, kept for the feed-health
    // notifier registration after the app is assembled.
    let mut health_handles: Vec<Arc<VenueHealth>> = Vec::new();
    // The catalog refresher's discovery errors, shared with the live
    // venues' health listings the Python way; empty when no refresher
    // runs, so the merge stays a no-op.
    let catalog_errors = Arc::new(CatalogErrors::default());
    // The trade recorder of the live venues, kept for the whole process:
    // the feed sessions touch its lease, the serving side reads the
    // recorded bars from it, and the shutdown flushes it.
    let mut recorder: Option<Arc<TradeRecorder>> = None;
    // The MIS recorder of the official TW path, flushed on shutdown so
    // SIGTERM cannot lose the final minutes' recordings.
    let mut mis_recorder: Option<Arc<MisRecorder>> = None;
    let database_url = env::var("JOSEPH_RUST_DATABASE_URL")
        .ok()
        .filter(|url| !url.is_empty());
    let store = match database_url.as_deref() {
        Some(url) => {
            let store = SqlStore::connect(url).await?;
            // A newer or edited schema stops the start with a plain message.
            let outcome = store.migrate().await.map_err(|err| err.to_string())?;
            if outcome.from != outcome.to {
                eprintln!(
                    "market database migrated from schema version {} to {}{}",
                    outcome.from,
                    outcome.to,
                    if outcome.stamped {
                        " (existing tables adopted as the baseline)"
                    } else {
                        ""
                    }
                );
            }
            Some(Arc::new(store))
        }
        None => None,
    };
    let (clock, provider, fixture): (Arc<dyn Clock>, Arc<dyn MarketDataPort>, bool) =
        match env::var("JOSEPH_RUST_SOURCE")
            .as_deref()
            .unwrap_or("fixture")
        {
            "fixture" => {
                if enable_overview || nifty.is_some() || yahoo_enabled {
                    return Err(
                        "live overview feeds and Yahoo require JOSEPH_RUST_SOURCE=live".into(),
                    );
                }
                let fixtures = Arc::new(FixtureFeed::new());
                (fixtures.clone(), fixtures, true)
            }
            // The deterministic DEMO venue of the Python service, on the
            // real clock: the system tests' and demos' only venue.
            "mock" => {
                if enable_overview || nifty.is_some() || yahoo_enabled {
                    return Err(
                        "live overview feeds and Yahoo require JOSEPH_RUST_SOURCE=live".into(),
                    );
                }
                let clock: Arc<dyn Clock> = Arc::new(SystemClock);
                let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
                venues = vec![Venue::Mock];
                demo_venue = Some(venue.clone());
                (clock, venue, true)
            }
            // `binance` predates the other venues and remains an alias of `live`.
            "binance" | "live" => {
                let clock: Arc<dyn Clock> = Arc::new(SystemClock);
                let binance = Arc::new(Binance::new(BinanceEndpoints::default(), clock.clone())?);
                if enable_overview {
                    overview = Some(Arc::new(BinanceSpotOverview::new(binance.clone())));
                }
                let yahoo = if yahoo_enabled {
                    let yahoo = Arc::new(Yahoo::new(YahooEndpoints::default(), clock.clone())?);
                    yahoo_overview = Some(Arc::new(yahoo.overview()));
                    // A keyed or licensed provider would win over Yahoo
                    // here when one is configured; until then the delayed
                    // fundamentals board is Yahoo's.
                    fundamentals_service =
                        Some(Arc::new(FundamentalsService::yahoo(yahoo.fundamentals())));
                    Some(yahoo)
                } else {
                    None
                };
                let list = env::var("JOSEPH_RUST_VENUES").unwrap_or_else(|_| DEFAULT_VENUES.into());
                let (router, routed, healths, record_ports, mis) =
                    live_router(&list, binance, yahoo, clock.clone(), store.as_ref())?;
                mis_recorder = mis;
                venues = routed;
                let book_router = live_books(&list, clock.clone())?;
                let booked: Vec<Venue> = book_router.routes().into_iter().map(|(v, _)| v).collect();
                books = Some(book_router);
                tickers = live_tickers(&list, clock.clone())?;
                let router: Arc<dyn MarketDataPort> = Arc::new(router);
                health_handles = healths.iter().map(|(health, _)| health.clone()).collect();
                // The trade recorder of the routed venues, as the Python
                // bootstrap's `_trade_recorder` builds it: the per-series
                // feed sessions touch its lease, the serving side reads the
                // recorded seconds and true delta from it, and `/v1/venues`
                // lists its recording notes.
                let recorder_settings = RecorderSettings::from_env();
                recorder = build_recorder(
                    &record_ports,
                    &venues,
                    store.as_ref(),
                    clock.clone(),
                    &recorder_settings,
                )
                .await?;
                let settings_note = recording_settings_note(&recorder_settings);
                live_venues = healths
                    .into_iter()
                    .filter_map(|(health, market_types)| {
                        let book = booked.contains(&health.venue());
                        LiveVenue::new(health, market_types, router.clone()).map(|venue| {
                            let venue = venue
                                .with_book(book)
                                .with_catalog_errors(catalog_errors.clone());
                            match recorder.as_deref() {
                                Some(recorder) => venue.with_recording(recorder, &settings_note),
                                None => venue,
                            }
                        })
                    })
                    .map(|venue| Arc::new(venue) as Arc<dyn VenueStatusPort>)
                    .collect();
                (clock, router, false)
            }
            _ => {
                return Err("JOSEPH_RUST_SOURCE must be fixture, mock, binance or live".into());
            }
        };
    // Demo and fixture runs serve deterministic synthetic fundamentals so
    // demos and e2e work without the Yahoo switch.
    if fixture && fundamentals_service.is_none() {
        fundamentals_service = Some(Arc::new(FundamentalsService::demo()));
    }
    // Shared by the market, which checks each adjusted basis, and the
    // cache, which keys adjusted bars by the epoch of that basis.
    let bases = Arc::new(BasisTracker::new());
    let provider: Arc<dyn MarketDataPort> = match &store {
        // DEMO bars are a pure function of time; caching them adds nothing.
        Some(_) if demo_venue.is_some() => provider,
        Some(store) => Arc::new(
            CachedMarketData::new(
                provider.clone(),
                store.clone(),
                Arc::new(TrackedBasis::new(provider, bases.clone())),
                clock.clone(),
            )
            .with_memory_bars(env_or(
                "JOSEPH_RUST_CANDLE_MEMORY_BARS",
                cache::DEFAULT_MEMORY_BARS,
            )?),
        ),
        None => provider,
    };
    // Timeframes a live venue does not publish are folded from shorter
    // native bars above the cache, which then serves the child bars.
    let provider: Arc<dyn MarketDataPort> = if fixture {
        provider
    } else {
        Arc::new(Aggregated::new(provider, clock.clone()))
    };
    // Recorded seconds seeding and true-delta enrichment over the folded
    // provider chain — the Python service's `_refresh` seeding, `_enrich`
    // and `DerivedBarsAdapter` delta — installed only with the recorder.
    let provider: Arc<dyn MarketDataPort> = match recorder.clone() {
        Some(recorder) => Arc::new(serving::RecordedServing::new(
            provider,
            recorder,
            clock.clone(),
        )),
        None => provider,
    };
    let instruments = match &demo_venue {
        Some(demo) => Arc::new(StaticDirectory::new(demo.listings(clock.now_ms()))),
        None => {
            let (directory, sink) = instrument_directory(store.as_ref(), fixture).await?;
            // Live venues re-list their instruments like the Python registry.
            let tick: u64 = env_or("JOSEPH_RUST_INSTRUMENT_REFRESH_S", 60)?;
            if !fixture && tick > 0 {
                let sources = catalog::live_sources(&venues, &clock)?;
                Arc::new(
                    CatalogRefresher::new(sources, sink, clock.clone())
                        .with_errors(catalog_errors.clone()),
                )
                .spawn(Duration::from_secs(tick));
            }
            directory
        }
    };
    // The Terminal calls this service from its own origin, as it calls the
    // Python Market service (JOSEPH_CORS_ORIGINS, the same default).
    let cors_origins = cors::parse_origins(env::var("JOSEPH_CORS_ORIGINS").ok().as_deref());
    // The heatmap service of the Python composition: DEMO mode builds no
    // sources at all — every dataset answers disabled there and the
    // Bitcoin pulse rides the same gate — while every other mode builds
    // the in-process overview ports that the Python service reaches
    // through its private Rust origins.
    let heatmap_demo = demo_venue.is_some();
    let heatmap_sources = if heatmap_demo {
        None
    } else {
        let binance_spot = overview.clone().map(|board| {
            Arc::new(joseph_market_engine::heatmap::SpotOverviewPort::new(board))
                as Arc<
                    dyn joseph_market_engine::heatmap::OverviewPort<
                            Board = joseph_market_feeds::overview::SpotBoard,
                        >,
                >
        });
        let nifty_port = match (&nifty_choice, &nifty, &yahoo_overview) {
            (Choice::Credentialed, Some((members, token)), _) => Some(Arc::new(
                joseph_market_engine::heatmap::NiftyOverviewPort::new(Arc::new(
                    NiftyOverview::new(members.clone(), token.clone(), clock.clone())?,
                )),
            )
                as Arc<
                    dyn joseph_market_engine::heatmap::OverviewPort<
                            Board = joseph_market_feeds::upstox::NiftyBoard,
                        >,
                >),
            (Choice::Yahoo, _, Some(yahoo)) => Some(Arc::new(
                joseph_market_engine::heatmap::YahooNiftyPort::new(yahoo.clone()),
            )
                as Arc<
                    dyn joseph_market_engine::heatmap::OverviewPort<
                            Board = joseph_market_feeds::upstox::NiftyBoard,
                        >,
                >),
            _ => None,
        };
        let sp500 = nonempty_path("JOSEPH_SP500_MEMBERS_FILE").map(|path| {
            Arc::new(joseph_market_engine::heatmap::LicensedSp500::new(path))
                as Arc<dyn joseph_market_engine::heatmap::Sp500Members>
        });
        let sp500_yahoo = yahoo_overview.clone().map(|board| {
            Arc::new(joseph_market_engine::heatmap::YahooSp500Port::new(board))
                as Arc<
                    dyn joseph_market_engine::heatmap::OverviewPort<
                            Board = joseph_market_feeds::yahoo::overview::Sp500Board,
                        >,
                >
        });
        let heatmap_coins = Some(Arc::new(joseph_market_engine::heatmap::CoinGeckoCoins::new(
            clock.clone(),
        ))
            as Arc<dyn joseph_market_engine::heatmap::CoinSource>);
        Some(joseph_market_engine::heatmap::HeatmapSources {
            binance_spot,
            nifty: nifty_port,
            sp500,
            sp500_yahoo,
            coins: heatmap_coins,
        })
    };
    let heatmap_entitlements = joseph_market_engine::heatmap::Entitlements {
        binance: names("JOSEPH_BINANCE_OVERVIEW_TENANTS"),
        nifty: names("JOSEPH_NIFTY_OVERVIEW_TENANTS"),
        sp500: names("JOSEPH_SP500_OVERVIEW_TENANTS"),
    };
    // The instrument groups and watchlists of the Python composition,
    // hoisted because the multi-backtest service consumes both seams.
    let groups = store.as_ref().map(|store| {
        Arc::new(joseph_market_engine::groups::Groups::new(
            store.clone(),
            clock.clone(),
            instruments.clone(),
            Some(Arc::new(
                joseph_market_engine::groups::sources::CoinGeckoCoins::new(clock.clone()),
            )),
            env::var("JOSEPH_SP500_MEMBERS_FILE")
                .ok()
                .filter(|path| !path.trim().is_empty())
                .map(|path| {
                    Arc::new(joseph_market_engine::groups::sources::LicensedSp500::new(
                        path,
                    ))
                        as Arc<dyn joseph_market_engine::groups::sources::Sp500Constituents>
                }),
        ))
    });
    let watchlists = store.as_ref().map(|store| {
        Arc::new(joseph_market_engine::watchlists::Watchlists::new(
            store.clone(),
            clock.clone(),
        ))
    });
    // The multi-backtest runs of the Python composition: a second pool
    // over the same database — the main store migrated first, so the
    // table from migration 0008 exists — with group IDs expanded through
    // the groups resolver and watchlist IDs through the watchlists
    // service, exactly where the Python bootstrap wires them.
    let multi_runs = match database_url.as_deref() {
        Some(url) => Some(Arc::new(
            joseph_market_engine::api::multi_backtests::MultiRuns::new(
                Arc::new(
                    joseph_market_engine::api::multi_backtests::SqlMultiRuns::connect(
                        url,
                        clock.now_ms() as i64,
                    )
                    .await?,
                ),
                clock.clone(),
                groups
                    .clone()
                    .map(|group| group as Arc<dyn joseph_market_engine::groups::GroupResolver>),
                watchlists.clone(),
            ),
        )),
        None => None,
    };
    // The MCP endpoint and the connection authority share one store; the
    // browser-control WebSocket and the session routes share one hub.
    let mcp_store = match database_url.as_deref() {
        Some(url) => Some(Arc::new(
            joseph_market_engine::mcp::connections::SqlConnections::connect(url).await?,
        )),
        None => None,
    };
    let mcp_authority = match &mcp_store {
        Some(connections) => Some(Arc::new(
            joseph_market_engine::mcp::connections::Authority::from_env(connections.clone())
                .await?,
        )),
        None => None,
    };
    let terminal_hub = Arc::new(joseph_market_engine::mcp::sessions::Hub::new());
    let options = V1Options {
        venues: venues.clone(),
        auth: auth_policy()?,
        groups,
        instruments: instruments.clone(),
        snapshots: demo_venue
            .clone()
            .map(|demo| demo as Arc<dyn joseph_market_engine::api::snapshot::SnapshotPort>),
        venue_status: demo_venue
            .clone()
            .map(|demo| demo as Arc<dyn VenueStatusPort>)
            .into_iter()
            .chain(live_venues)
            .collect(),
        venue_snapshots: tickers,
        stale_after_ms: match env::var("JOSEPH_RUST_SNAPSHOT_STALE_AFTER_MS") {
            Ok(value) => value.parse()?,
            Err(_) => joseph_market_engine::api::DEFAULT_STALE_AFTER_MS,
        },
        scripts: match scripts_settings()? {
            Some(settings) => Some(ScriptsHost::start(settings, store.clone()).await?),
            None => None,
        },
        alerts: match &store {
            Some(store) => Some(AlertsHost::new(AlertSettings::from_env()?, store.clone())?),
            None => None,
        },
        watchlists,
        multi_runs,
        screener: match &store {
            Some(store) => {
                joseph_market_engine::screening::jobs::fail_interrupted(store).await;
                Some(Arc::new(joseph_market_engine::screening::Screener::new(
                    store.clone(),
                    clock.clone(),
                )))
            }
            None => None,
        },
        stream_origins: cors_origins.clone(),
        workspaces: store
            .clone()
            .map(|store| store as Arc<dyn joseph_market_store::WorkspaceStore>),
        runs: store
            .clone()
            .map(|store| store as Arc<dyn joseph_market_store::BacktestRunStore>),
        mcp_connections: mcp_authority.clone(),
        // The Python composition always builds the terminal hub; the
        // routes gate on it being configured.
        terminal_sessions: Some(terminal_hub.clone()),
        market_intel: {
            // The news and US-exchange parts degrade to their 503s
            // without credentials. The Bitcoin pulse rides the heatmap
            // sources' gate: Python's DEMO mode builds no heatmap
            // sources, so its pulse degrades to UNKNOWN there; every
            // other mode always provides the keyless global summary.
            let mut intel =
                joseph_market_engine::api::market_intel::MarketIntel::from_env(clock.clone())?;
            intel.coins = (!heatmap_demo).then(|| {
                Arc::new(
                    joseph_market_engine::api::market_intel::coins::CoinGeckoGlobal::new(
                        clock.clone(),
                    ),
                )
                    as Arc<dyn joseph_market_engine::api::market_intel::pulse::GlobalMarkets>
            });
            Some(Arc::new(intel))
        },
        heatmap: Some(Arc::new(
            joseph_market_engine::heatmap::HeatmapService::new(
                instruments.clone(),
                venues.clone(),
                clock.clone(),
                heatmap_sources,
                joseph_market_engine::heatmap::BUDGET_S,
                heatmap_entitlements,
            ),
        )),
        // The delayed fundamentals board: Yahoo when the switch is on,
        // the demo venue's synthetic rows in demo and fixture runs, and
        // the 503 otherwise.
        fundamentals: fundamentals_service,
        ..V1Options::default()
    };
    let mut market = Market::new(provider, clock.clone()).with_bases(bases);
    if let Some(recorder) = recorder.clone() {
        // Every candle a feed session produces marks the instrument in use:
        // the touch hook rides the per-series `SharedFeed` lease points, as
        // the Python service's `on_candle` touches the recorder's lease.
        market = market.with_touch(Arc::new(move |instrument| {
            recorder.touch(instrument);
        }));
    }
    if let Some(books) = books {
        market = market.with_books(Arc::new(books), book_settings()?);
    }
    if let Some(demo) = &demo_venue {
        market = market.with_books(demo.clone(), BookSettings::default());
    }
    let listener = tokio::net::TcpListener::bind(bind).await?;
    eprintln!(
        "Joseph Rust migration server listening at {}",
        listener.local_addr()?
    );
    let (mut app, v1) = app_with(market, clock.clone(), wasm_dir, fixture, options);
    // Register the feed-health notifier: venue-state transitions then reach
    // the feed_health subscribers through the stream hub. Demo health is
    // static, so the handles stay empty and this is a no-op there.
    let notifier =
        joseph_market_engine::api::stream::health_notifier(v1.hub.clone(), v1.metrics.clone());
    for health in &health_handles {
        health.set_notifier(notifier.clone());
    }
    scripts::spawn_background(&v1);
    alerts::spawn_background(&v1);
    if let Some(host) = v1.scripts.clone().filter(|host| host.docker.enabled()) {
        // Remove the containers created ahead of use before exiting, as the
        // Python service closes its runner on shutdown.
        tokio::spawn(async move {
            stop_signal().await;
            host.docker.close().await;
            std::process::exit(0);
        });
    }
    if let Some(recorder) = recorder.clone() {
        // Flush the open recording segments and drain the archive writer on
        // shutdown, as the Python service stops its recorder before closing
        // the adapters it reads from.
        tokio::spawn(async move {
            stop_signal().await;
            recorder.stop().await;
            std::process::exit(0);
        });
    }
    if let Some(mis_recorder) = mis_recorder {
        // Force-persist the open MIS recordings on shutdown, as Python's
        // `close` does: the watches clear, the pollers cancel and the
        // final minutes reach the archive before the process exits.
        tokio::spawn(async move {
            stop_signal().await;
            mis_recorder.stop().await;
            std::process::exit(0);
        });
    }
    if let Some(overview) = overview {
        app = with_binance_spot_overview(app, overview);
    }
    if let Some(dir) = nonempty_path("JOSEPH_RUST_TERMINAL_DIR") {
        app = with_rust_terminal(app, dir);
    }
    if let Some(yahoo) = &yahoo_overview {
        app = with_sp500_overview(app, yahoo.clone());
    }
    let nifty_feed = match (nifty_choice, nifty, yahoo_overview) {
        (Choice::Credentialed, Some((members, token)), _) => Some(NiftyFeed::Upstox(Arc::new(
            NiftyOverview::new(members, token, clock)?,
        ))),
        (Choice::Yahoo, _, Some(yahoo)) => Some(NiftyFeed::Yahoo(yahoo)),
        _ => None,
    };
    if let Some(feed) = nifty_feed {
        app = with_nifty_overview(app, feed);
    }
    // The MCP endpoint serves `/mcp` and the browser-control WebSocket on
    // the engine's own origin. It authenticates MCP bearer tokens itself,
    // so it merges outside the API's route layer; without a database there
    // are no connection grants and nothing to serve.
    if let (Some(mcp_store), Some(authority)) = (mcp_store, mcp_authority.as_ref()) {
        let address = listener.local_addr()?;
        let host = match address.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => "127.0.0.1".to_owned(),
            IpAddr::V6(ip) if ip.is_unspecified() => "[::1]".to_owned(),
            IpAddr::V6(ip) => format!("[{ip}]"),
            ip => ip.to_string(),
        };
        let endpoint = joseph_market_engine::mcp::endpoint::Endpoint::new(
            joseph_market_engine::mcp::endpoint::EndpointConfig {
                store: mcp_store,
                resource: authority.resource().to_owned(),
                // Verify with the authority's effective key: an
                // environment override must sign and verify identically.
                signing_key: Some(authority.signing_key().to_owned()),
                dev_tokens: joseph_market_engine::mcp::verify::parse_dev_tokens(
                    &env::var("JOSEPH_RUST_DEV_TOKENS").unwrap_or_default(),
                )?,
                market_origin: format!("http://{host}:{}", address.port()),
                execution_origin: env::var("JOSEPH_EXECUTION_URL")
                    .unwrap_or_else(|_| "http://localhost:8100".to_owned()),
                timeout: Duration::from_secs(45),
                cors_origins: cors_origins.clone(),
                allowed_hosts: Vec::new(),
                max_concurrent_calls: 8,
                terminal_sessions: Some(terminal_hub.clone()),
                authenticator: Some(v1.auth.authenticator.clone()),
            },
        )
        .await?;
        app = app.merge(joseph_market_engine::mcp::endpoint::endpoint_router(
            endpoint,
        ));
    }
    let app = cors::with_cors(app, cors_origins);
    axum::serve(listener, app).await?;
    Ok(())
}

/// Routes each venue in the comma-separated `venues` list to its public
/// adapter, reusing `binance` and the optional opt-in `yahoo` source and
/// timestamping data with `clock`. Every venue's provider records its feed
/// health. Returns the router, the venues in list order, each venue's
/// health with its routed market types, the recordable venues' trade
/// ports (the raw adapters, the same ones the seconds bars are built
/// from), the MIS recorder the official TW path attached, and an error
/// for an unknown, duplicate or empty list entry.
fn live_router(
    venues: &str,
    binance: Arc<Binance>,
    yahoo: Option<Arc<Yahoo>>,
    clock: Arc<dyn Clock>,
    store: Option<&Arc<SqlStore>>,
) -> Result<LiveRoutes, Box<dyn Error>> {
    let mut router = MarketRouter::new();
    let mut shared = SharedSources {
        yahoo,
        ..SharedSources::default()
    };
    let mut seen = Vec::new();
    let mut healths = Vec::new();
    let mut record_ports: Vec<(Venue, Arc<dyn TradePort>)> = Vec::new();
    for name in venues.split(',').map(str::trim) {
        let venue: Venue = name
            .parse()
            .map_err(|_| format!("JOSEPH_RUST_VENUES lists unknown venue {name:?}"))?;
        if seen.contains(&venue) {
            return Err(format!("JOSEPH_RUST_VENUES lists {name} twice").into());
        }
        seen.push(venue);
        let routes: Vec<(MarketType, Arc<dyn MarketDataPort>)> = match venue {
            Venue::Binance => {
                // Seconds bars of the perpetuals are built from aggTrades.
                record_ports.push((Venue::Binance, binance.clone()));
                let binance = Arc::new(SecondsBars::new(binance.clone(), clock.clone()));
                vec![
                    (MarketType::Spot, binance.clone()),
                    (MarketType::Perp, binance),
                ]
            }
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
            Venue::Hyperliquid => {
                let hyperliquid = Arc::new(Hyperliquid::new(
                    HyperliquidEndpoints::default(),
                    clock.clone(),
                )?);
                // Seconds bars are built from the live trade stream, which
                // the recorder also consumes.
                record_ports.push((Venue::Hyperliquid, hyperliquid.clone()));
                vec![(
                    MarketType::Perp,
                    Arc::new(SecondsBars::new(hyperliquid, clock.clone())),
                )]
            }
            Venue::Bitget => {
                // Seconds bars of the perpetuals are built from the trade
                // channel; spot symbols have none and delegate unchanged.
                let bitget = Arc::new(Bitget::new(BitgetEndpoints::default(), clock.clone())?);
                record_ports.push((Venue::Bitget, bitget.clone()));
                let bitget = Arc::new(SecondsBars::new(bitget, clock.clone()));
                vec![
                    (MarketType::Spot, bitget.clone()),
                    (MarketType::Perp, bitget),
                ]
            }
            Venue::Deriv => vec![(
                MarketType::Spot,
                Arc::new(Deriv::new(DerivEndpoints::default(), clock.clone())?),
            )],
            Venue::Mexc => {
                // Seconds bars are built from the live deal stream; the
                // venue has no trade history, so sessions alone serve them.
                let mexc = Arc::new(Mexc::new(MexcEndpoints::default(), clock.clone())?);
                record_ports.push((Venue::Mexc, mexc.clone()));
                vec![(
                    MarketType::Perp,
                    Arc::new(SecondsBars::new(mexc, clock.clone())),
                )]
            }
            Venue::Lighter => {
                // Seconds bars are built from the live trade stream and its
                // ~53-minute REST history, which the recorder also consumes.
                let lighter = Arc::new(Lighter::new(
                    LighterEndpoints::default(),
                    clock.clone(),
                    lighter::DEFAULT_POLL_INTERVAL,
                )?);
                record_ports.push((Venue::Lighter, lighter.clone()));
                vec![(
                    MarketType::Perp,
                    Arc::new(SecondsBars::new(lighter, clock.clone())),
                )]
            }
            Venue::Twse | Venue::Tpex => {
                let taiwan = shared.taiwan(&clock, store)?;
                vec![
                    (MarketType::Stock, taiwan.clone()),
                    (MarketType::Etf, taiwan),
                ]
            }
            Venue::Nasdaq | Venue::Nyse | Venue::Cboe => {
                let stocks = shared.us_stocks(&clock)?;
                vec![
                    (MarketType::Stock, stocks.clone()),
                    (MarketType::Etf, stocks),
                ]
            }
            Venue::Nse => {
                let yahoo: Arc<dyn MarketDataPort> = shared.yahoo.clone().ok_or(
                    "nse needs JOSEPH_YAHOO_ENABLED=true: Yahoo is the only NSE history source",
                )?;
                vec![(MarketType::Stock, yahoo.clone()), (MarketType::Etf, yahoo)]
            }
            Venue::Treasury => vec![(MarketType::Rate, shared.treasury(&clock)?)],
            _ => return Err(format!("the Rust slice has no live adapter for {venue}").into()),
        };
        let health = Arc::new(VenueHealth::new(
            venue,
            clock.clone(),
            joseph_market_engine::api::DEFAULT_STALE_AFTER_MS,
        ));
        let mut market_types = Vec::new();
        for (market_type, provider) in routes {
            market_types.push(market_type);
            let tracked = Arc::new(Tracked::new(provider, health.clone()));
            router = router.route(venue, market_type, tracked);
        }
        healths.push((health, market_types));
    }
    Ok((
        router,
        seen,
        healths,
        record_ports,
        shared.mis_recorder.clone(),
    ))
}

/// Builds the trade recorder of the live venues, mirroring the Python
/// bootstrap's `_trade_recorder`: gated on `JOSEPH_TRADE_RECORDING`, over
/// the `JOSEPH_TRADE_ARCHIVE_URL` store (else the main database, as
/// Python's `archive_engine or engine`), with the enabled day archives of
/// the routed venues. The recorder must be built inside a tokio runtime,
/// which hosts its writer task. Returns None when recording is disabled,
/// no recordable venue is routed, or no database is configured (the
/// Python service always has one).
async fn build_recorder(
    record_ports: &[(Venue, Arc<dyn TradePort>)],
    venues: &[Venue],
    store: Option<&Arc<SqlStore>>,
    clock: Arc<dyn Clock>,
    settings: &RecorderSettings,
) -> Result<Option<Arc<TradeRecorder>>, Box<dyn Error>> {
    if !trade_recording_enabled() {
        return Ok(None);
    }
    let Some(store) = store else {
        eprintln!(
            "trade recording is enabled but JOSEPH_RUST_DATABASE_URL is unset; \
public trades are not recorded"
        );
        return Ok(None);
    };
    let recorded: Vec<TradeVenue> = record_ports
        .iter()
        .filter_map(|(venue, port)| {
            RECORD_FACTS
                .iter()
                .find(|(recorded, _, _)| recorded == venue)
                .map(|(_, trades_history, taker_volume)| TradeVenue {
                    venue: *venue,
                    port: port.clone(),
                    trades_history: *trades_history,
                    taker_volume: *taker_volume,
                })
        })
        .collect();
    if recorded.is_empty() {
        return Ok(None);
    }
    let archive: Arc<dyn TradeArchive> = match trade_archive_url() {
        Some(url) => {
            let archive = SqlStore::connect(&url).await?;
            let outcome = archive.migrate().await.map_err(|err| err.to_string())?;
            if outcome.from != outcome.to {
                eprintln!(
                    "trade archive database migrated from schema version {} to {}",
                    outcome.from, outcome.to
                );
            }
            Arc::new(archive)
        }
        None => store.clone(),
    };
    let mut day_archives: Vec<Arc<dyn DayArchive>> = Vec::new();
    if parse_flag(env::var("JOSEPH_BINANCE_ARCHIVE").ok().as_deref(), true)
        && venues.contains(&Venue::Binance)
    {
        let dir = env_or(
            "JOSEPH_BINANCE_ARCHIVE_DIR",
            "./var/binance-vision".to_owned(),
        )?;
        day_archives.push(Arc::new(BinanceVision::new(dir)?));
    }
    if parse_flag(env::var("JOSEPH_BITGET_ARCHIVE").ok().as_deref(), true)
        && venues.contains(&Venue::Bitget)
    {
        let dir = env_or(
            "JOSEPH_BITGET_ARCHIVE_DIR",
            "./var/bitget-archive".to_owned(),
        )?;
        day_archives.push(Arc::new(BitgetArchive::new(dir)?));
    }
    if parse_flag(env::var("JOSEPH_LIGHTER_ARCHIVE").ok().as_deref(), true)
        && venues.contains(&Venue::Lighter)
    {
        // The Lighter archive streams the AWS Parquet trade files per
        // request; nothing is cached on disk, so it takes no directory.
        day_archives.push(Arc::new(LighterArchive::new()?));
    }
    let names: Vec<String> = recorded
        .iter()
        .map(|venue| venue.venue.as_str().to_owned())
        .collect();
    let recorder = TradeRecorder::new(recorded, archive, clock, settings.clone(), day_archives);
    eprintln!(
        "recording public trades of {} (retained {} days)",
        names.join(", "),
        settings.retention_ms / 86_400_000
    );
    recorder.start();
    Ok(Some(recorder))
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
/// Also returns the sink through which refreshed listings replace them.
async fn instrument_directory(
    store: Option<&Arc<SqlStore>>,
    fixture: bool,
) -> Result<(Arc<dyn InstrumentDirectory>, Arc<dyn CatalogSink>), Box<dyn Error>> {
    let seed = match nonempty_path("JOSEPH_RUST_INSTRUMENTS_FILE") {
        Some(path) => {
            let (listings, skipped) =
                Listing::parse_list_lenient(&tokio::fs::read_to_string(path).await?)?;
            if !skipped.is_empty() {
                eprintln!(
                    "skipped {} instruments that are not contract instruments: {}",
                    skipped.len(),
                    skipped.join(", ")
                );
            }
            Some(listings)
        }
        None if fixture => Some(Listing::parse_list(FIXTURE_INSTRUMENTS)?),
        None => None,
    };
    let Some(store) = store else {
        let directory = Arc::new(SharedDirectory::new(seed.unwrap_or_default()));
        return Ok((directory.clone(), directory));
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
    Ok((
        Arc::new(CatalogDirectory::new(catalog.clone())),
        Arc::new(StoreSink(catalog)),
    ))
}

/// Returns the live order-book settings, reading how long a book opened
/// by snapshot requests stays open from `JOSEPH_RUST_ORDERBOOK_IDLE_S`.
fn book_settings() -> Result<BookSettings, Box<dyn Error>> {
    let mut settings = BookSettings::default();
    if let Ok(value) = env::var("JOSEPH_RUST_ORDERBOOK_IDLE_S") {
        settings.idle_after = Duration::try_from_secs_f64(value.parse()?)
            .map_err(|_| "JOSEPH_RUST_ORDERBOOK_IDLE_S must be a nonnegative number")?;
    }
    Ok(settings)
}

/// Routes the order books of each venue in the comma-separated, already
/// validated `venues` list that has a book adapter, timestamping data with
/// `clock`. Venues without one (Deriv publishes no book) are left out.
fn live_books(venues: &str, clock: Arc<dyn Clock>) -> Result<BookRouter, Box<dyn Error>> {
    use joseph_market_feeds::{
        bitget_book::{BitgetBook, BitgetBookEndpoints},
        coinbase_book::{CoinbaseBook, CoinbaseBookEndpoints},
        kraken_book::{KrakenBook, KrakenBookEndpoints},
        lighter_book::{LighterBook, LighterBookEndpoints},
        mexc_book::{MexcBook, MexcBookEndpoints},
        okx_book::{OkxBook, OkxBookEndpoints},
    };
    let mut books = BookRouter::new();
    for name in venues.split(',').map(str::trim) {
        let venue: Venue = name
            .parse()
            .map_err(|_| format!("unknown venue {name:?}"))?;
        let both = |provider: Arc<dyn BookPort>| {
            vec![
                (MarketType::Spot, provider.clone()),
                (MarketType::Perp, provider),
            ]
        };
        let routes: Vec<(MarketType, Arc<dyn BookPort>)> = match venue {
            Venue::Binance => both(Arc::new(BinanceBook::new(
                BinanceBookEndpoints::default(),
                clock.clone(),
            )?)),
            Venue::Bybit => both(Arc::new(BybitBook::new(
                BybitEndpoints::default(),
                clock.clone(),
            )?)),
            Venue::Okx => both(Arc::new(OkxBook::new(
                OkxBookEndpoints::default(),
                clock.clone(),
            )?)),
            Venue::Bitget => both(Arc::new(BitgetBook::new(
                BitgetBookEndpoints::default(),
                clock.clone(),
            )?)),
            Venue::Coinbase => vec![(
                MarketType::Spot,
                Arc::new(CoinbaseBook::new(
                    CoinbaseBookEndpoints::default(),
                    clock.clone(),
                )?),
            )],
            Venue::Kraken => vec![(
                MarketType::Spot,
                Arc::new(KrakenBook::new(
                    KrakenBookEndpoints::default(),
                    clock.clone(),
                )?),
            )],
            Venue::Hyperliquid => vec![(
                MarketType::Perp,
                Arc::new(Hyperliquid::new(
                    HyperliquidEndpoints::default(),
                    clock.clone(),
                )?),
            )],
            Venue::Mexc => vec![(
                MarketType::Perp,
                Arc::new(MexcBook::new(MexcBookEndpoints::default(), clock.clone())?),
            )],
            Venue::Lighter => vec![(
                MarketType::Perp,
                Arc::new(LighterBook::new(
                    LighterBookEndpoints::default(),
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

/// A venue and its ticker snapshot provider.
type VenueSnapshots = (Venue, Arc<dyn SnapshotPort>);

/// Returns the ticker snapshot provider of each crypto venue in the
/// comma-separated, already validated `venues` list, timestamping data with
/// `clock`. Their instruments get the Python service's snapshot (last, mark,
/// best bid and ask, 24-hour statistics, funding and open interest); other
/// venues keep the candle-derived snapshot.
fn live_tickers(
    venues: &str,
    clock: Arc<dyn Clock>,
) -> Result<Vec<VenueSnapshots>, Box<dyn Error>> {
    use joseph_market_feeds::{
        binance_ticker::{BinanceTicker, BinanceTickerEndpoints},
        bitget_ticker::{BitgetTicker, BitgetTickerEndpoints},
        bybit_ticker::{BybitTicker, BybitTickerEndpoints},
        coinbase_ticker::{CoinbaseTicker, CoinbaseTickerEndpoints},
        deriv_ticker::DerivTicker,
        hyperliquid_ticker::{HyperliquidTicker, HyperliquidTickerEndpoints},
        kraken_ticker::{KrakenTicker, KrakenTickerEndpoints},
        lighter_ticker::{LighterTicker, LighterTickerEndpoints},
        mexc_ticker::{MexcTicker, MexcTickerEndpoints},
        okx_ticker::{OkxTicker, OkxTickerEndpoints},
    };
    let mut routes: Vec<VenueSnapshots> = Vec::new();
    for name in venues.split(',').map(str::trim) {
        let venue: Venue = name
            .parse()
            .map_err(|_| format!("unknown venue {name:?}"))?;
        let clock = clock.clone();
        let provider: Arc<dyn SnapshotPort> = match venue {
            Venue::Binance => Arc::new(BinanceTicker::new(
                BinanceTickerEndpoints::default(),
                clock,
            )?),
            Venue::Bybit => Arc::new(BybitTicker::new(BybitTickerEndpoints::default(), clock)?),
            Venue::Okx => Arc::new(OkxTicker::new(OkxTickerEndpoints::default(), clock)?),
            Venue::Coinbase => Arc::new(CoinbaseTicker::new(
                CoinbaseTickerEndpoints::default(),
                clock,
            )?),
            Venue::Kraken => Arc::new(KrakenTicker::new(KrakenTickerEndpoints::default(), clock)?),
            Venue::Hyperliquid => Arc::new(HyperliquidTicker::new(
                HyperliquidTickerEndpoints::default(),
                clock,
            )?),
            Venue::Bitget => Arc::new(BitgetTicker::new(BitgetTickerEndpoints::default(), clock)?),
            Venue::Mexc => Arc::new(MexcTicker::new(MexcTickerEndpoints::default(), clock)?),
            Venue::Lighter => Arc::new(LighterTicker::new(
                LighterTickerEndpoints::default(),
                clock,
            )?),
            Venue::Deriv => Arc::new(DerivTicker::new(DerivEndpoints::default(), clock)?),
            _ => continue,
        };
        routes.push((venue, provider));
    }
    Ok(routes)
}

/// Equity and rate providers that serve several venues, built on first use.
/// Credentials are optional: a provider without them is routed and reports
/// its venue unavailable instead of failing startup.
#[derive(Default)]
struct SharedSources {
    /// Fugle or the official TWSE/TPEx reports, for both Taiwan venues.
    taiwan: Option<Arc<dyn MarketDataPort>>,
    /// Alpaca or Yahoo, for the Nasdaq, NYSE and Cboe BZX listings.
    alpaca: Option<Arc<dyn MarketDataPort>>,
    /// The opt-in Yahoo source, when `JOSEPH_YAHOO_ENABLED` is set.
    yahoo: Option<Arc<Yahoo>>,
    /// Treasury yield curves with the optional FRED series.
    treasury: Option<Arc<dyn MarketDataPort>>,
    /// The MIS recorder of the official TW path, for the shutdown flush.
    mis_recorder: Option<Arc<MisRecorder>>,
}

impl SharedSources {
    /// Returns the Taiwan provider chosen by `JOSEPH_TW_DATA_SOURCE` (`twse`
    /// by default or `fugle`), timestamping data with `clock`. The official
    /// source also serves the recorded MIS minutes of `store`, as the Python
    /// service serves them from its bar archive.
    fn taiwan(
        &mut self,
        clock: &Arc<dyn Clock>,
        store: Option<&Arc<SqlStore>>,
    ) -> Result<Arc<dyn MarketDataPort>, Box<dyn Error>> {
        if let Some(taiwan) = &self.taiwan {
            return Ok(taiwan.clone());
        }
        let choice = env::var("JOSEPH_TW_DATA_SOURCE").unwrap_or_default();
        let taiwan: Arc<dyn MarketDataPort> = match choice.trim().to_ascii_lowercase().as_str() {
            "" | "twse" => {
                let official: Arc<dyn MarketDataPort> = Arc::new(TaiwanExchange::new(
                    TaiwanEndpoints::default(),
                    clock.clone(),
                )?);
                // Python records MIS intraday minutes into the bar archive
                // and serves them from it; only the official path is wrapped,
                // because Python routes intraday to Fugle instead of MIS when
                // Fugle is the configured source. The recorder polls MIS for
                // the watched codes and the read side merges the live
                // recording over the archive, as `_mis_minutes` does.
                match store {
                    Some(store) => {
                        let recorder = Arc::new(MisRecorder::new(store.clone(), clock.clone())?);
                        // Keep the recorder for the shutdown flush, as
                        // Python's `close` force-persists the recordings.
                        self.mis_recorder = Some(recorder.clone());
                        Arc::new(
                            RecordedMinutes::new(official, store.clone(), clock.clone())
                                .with_recorder(recorder),
                        )
                    }
                    None => official,
                }
            }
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

    /// Returns the US stock provider: Alpaca configured by `JOSEPH_ALPACA_*`
    /// when its keys are set, else Yahoo when enabled, else Alpaca without
    /// keys (which reports itself not configured).
    fn us_stocks(
        &mut self,
        clock: &Arc<dyn Clock>,
    ) -> Result<Arc<dyn MarketDataPort>, Box<dyn Error>> {
        if let Some(alpaca) = &self.alpaca {
            return Ok(alpaca.clone());
        }
        let config = AlpacaConfig::from_lookup(|name| env::var(name).ok())?;
        let provider: Arc<dyn MarketDataPort> = match (
            choose(config.configured(), self.yahoo.is_some()),
            &self.yahoo,
        ) {
            (Choice::Yahoo, Some(yahoo)) => yahoo.clone(),
            _ => Arc::new(Alpaca::new(
                AlpacaEndpoints::default(),
                config,
                clock.clone(),
            )?),
        };
        self.alpaca = Some(provider.clone());
        Ok(provider)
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

/// Returns the value of environment variable `name` parsed as `T`, or
/// `default` when it is unset or blank.
fn env_or<T: std::str::FromStr>(name: &str, default: T) -> Result<T, Box<dyn Error>> {
    match env::var(name) {
        Ok(value) if !value.trim().is_empty() => value
            .trim()
            .parse()
            .map_err(|_| format!("{name} has an invalid value").into()),
        _ => Ok(default),
    }
}

/// Returns whether the boolean variable `name` is on (`1`, `true`, `yes`,
/// `on`), `default` when unset.
fn env_flag(name: &str, default: bool) -> bool {
    match env::var(name) {
        Ok(value) if !value.trim().is_empty() => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        _ => default,
    }
}

/// Returns the interval in seconds of variable `name`, `default` when unset
/// and at least `minimum`, as the Python settings bound it; a value that is
/// not a finite number is a configuration error.
fn interval(name: &str, default: f64, minimum: f64) -> Result<Duration, Box<dyn Error>> {
    let seconds: f64 = env_or(name, default)?;
    if !seconds.is_finite() {
        return Err(format!("{name} must be a finite number of seconds").into());
    }
    Ok(Duration::from_secs_f64(seconds.max(minimum)))
}

/// Reads the scripts settings: `JOSEPH_RUST_PYTHON_WORKER` (a JSON array,
/// the command that starts the Market service's Python interpreter) enables
/// the scripts API; the rest are the Python service's variables. Returns
/// None without a worker command.
fn scripts_settings() -> Result<Option<ScriptsSettings>, Box<dyn Error>> {
    let raw = env::var("JOSEPH_RUST_PYTHON_WORKER").unwrap_or_default();
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let command: Vec<String> = serde_json::from_str(&raw)
        .map_err(|_| "JOSEPH_RUST_PYTHON_WORKER must be a JSON array of strings")?;
    if command.is_empty() {
        return Err("JOSEPH_RUST_PYTHON_WORKER names no command".into());
    }
    let cpus = std::thread::available_parallelism().map_or(2, usize::from);
    let seconds = |name: &str, default: u64, minimum: u64| -> Result<Duration, Box<dyn Error>> {
        Ok(Duration::from_secs(env_or(name, default)?.max(minimum)))
    };
    let nonempty = |name: &str| env::var(name).ok().filter(|value| !value.trim().is_empty());
    Ok(Some(ScriptsSettings {
        worker: WorkerSettings {
            command,
            // The deployment's command carries its own environment (an
            // `env(1)` prefix on Unix); nothing extra is set here.
            env: Vec::new(),
            processes: env_or("JOSEPH_SCRIPT_PROCESSES", cpus.clamp(2, 4))?,
            timeout: seconds("JOSEPH_RUST_SCRIPT_TIMEOUT_S", 60, 1)?,
            startup: seconds("JOSEPH_RUST_SCRIPT_STARTUP_S", 120, 1)?,
        },
        strategy_interval: interval("JOSEPH_STRATEGY_INTERVAL_S", 10.0, 1.0)?,
        activations_enabled: env_flag("JOSEPH_STRATEGY_ACTIVATIONS_ENABLED", true),
        alert_interval: interval("JOSEPH_ALERT_INTERVAL_S", 2.0, 0.5)?,
        execution_url: nonempty("JOSEPH_EXECUTION_URL"),
        service_token: nonempty("JOSEPH_SERVICE_TOKEN"),
        forward_signals: env_flag("JOSEPH_FORWARD_SIGNALS", true),
        docker: scripts::docker::DockerSettings::from_lookup(|name| env::var(name).ok())?,
        wasm_dir: nonempty_path(scripts::wasm::DIR_ENV),
        disabled: names("JOSEPH_SCRIPT_PLUGINS_DISABLED"),
        required: names("JOSEPH_SCRIPT_PLUGINS_REQUIRED"),
    }))
}

/// Waits for SIGTERM or SIGINT.
#[cfg(unix)]
async fn stop_signal() {
    let mut terminate =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            match terminate.as_mut() {
                Some(signal) => { signal.recv().await; }
                None => std::future::pending::<()>().await,
            }
        } => {}
    }
}

/// Waits for Ctrl+C; Windows has no SIGTERM, so Ctrl+C is the whole
/// contract of [`stop_signal`] there.
#[cfg(not(unix))]
async fn stop_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

/// Returns the comma-separated items of environment variable `name`.
fn names(name: &str) -> Vec<String> {
    env::var(name)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Interprets the nonempty value of environment variable `name` as a file path.
fn nonempty_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
