// SPDX-License-Identifier: MIT
//! Versioned v1 REST and WebSocket adapters with the Python Market
//! service's contracts: instruments, candles, snapshots, the market stream,
//! the error envelope and bearer-token authentication.

pub mod activations;
pub mod alerts;
pub mod auth;
pub mod backtest_analytics;
pub mod backtests;
pub mod calendars;
pub mod candles;
pub mod error;
pub mod fundamentals;
pub mod ids;
pub mod instruments;
pub mod market_intel;
pub mod multi_backtests;
pub mod screening;
pub mod scripts;
pub mod snapshot;
pub mod stream;
pub mod venues;
pub mod watchlists;
pub mod workspaces;

use crate::metrics::MetricsRegistry;
use error::V1Error;
use joseph_contracts::Venue;
use joseph_market_core::{Clock, Market};
use std::sync::Arc;

/// Default age at which a snapshot is flagged stale, as in the Python service.
pub const DEFAULT_STALE_AFTER_MS: u64 = 30_000;

/// Configuration of the v1 adapters beyond the candle market.
#[derive(Clone)]
pub struct V1Options {
    /// Enabled venues in search-rank order. When empty, every venue the
    /// market routes is served and venue checks fall to the market.
    pub venues: Vec<Venue>,
    /// Bearer-token policy; off by default.
    pub auth: auth::AuthPolicy,
    /// Instrument catalog searched by `/v1/instruments`.
    pub instruments: Arc<dyn instruments::InstrumentDirectory>,
    /// Snapshot source, or `None` to derive snapshots from candles.
    pub snapshots: Option<Arc<dyn snapshot::SnapshotPort>>,
    /// Venue ticker snapshots; other venues derive snapshots from candles.
    /// Unused when `snapshots` is set.
    pub venue_snapshots: Vec<(Venue, Arc<dyn snapshot::SnapshotPort>)>,
    /// Age at which a snapshot is flagged stale, in milliseconds.
    pub stale_after_ms: u64,
    /// Stream retention and per-client queue bounds.
    pub stream: stream::HubLimits,
    /// Venues listed by `/v1/venues`, in configuration order.
    pub venue_status: Vec<Arc<dyn venues::VenueStatusPort>>,
    /// Prometheus registry served by `/metrics`.
    pub metrics: Arc<MetricsRegistry>,
    /// Scripts application, when a Python script worker is configured.
    pub scripts: Option<Arc<crate::scripts::ScriptsHost>>,
    /// Alerts application (subscriptions and the outbox dispatcher), when a
    /// database is configured.
    pub alerts: Option<Arc<crate::alerts::AlertsHost>>,
    /// Saved watchlists, when a database is configured.
    pub watchlists: Option<Arc<crate::watchlists::Watchlists>>,
    /// Browser origins that may open the market stream from another origin
    /// (`JOSEPH_CORS_ORIGINS`; `*` allows any). Same-origin pages always may.
    pub stream_origins: Vec<String>,
    /// Terminal workspace sets, when a database is configured.
    pub workspaces: Option<Arc<dyn joseph_market_store::WorkspaceStore>>,
    /// The screener (screens and saved setups), when a database is
    /// configured.
    pub screener: Option<Arc<crate::screening::Screener>>,
    /// Persisted strategy backtest runs, when a database is configured.
    pub runs: Option<Arc<dyn joseph_market_store::BacktestRunStore>>,
    /// The tenant's multi-instrument backtest runs, when a database is
    /// configured: the persisted rows, the resolvers and the
    /// in-flight batch jobs.
    pub multi_runs: Option<Arc<multi_backtests::MultiRuns>>,
    /// Instrument groups application, when a database is configured.
    pub groups: Option<Arc<crate::groups::Groups>>,
    /// Heatmap service over the configured public market overview sources.
    pub heatmap: Option<Arc<crate::heatmap::HeatmapService>>,
    /// Market-intel services (licensed news, US options and extended
    /// hours, the pulse's CoinGecko source), when configured.
    pub market_intel: Option<Arc<market_intel::MarketIntel>>,
    /// The delayed fundamentals board, when a provider is configured:
    /// Yahoo's quoteSummary source or the demo venue's synthetic rows.
    /// Without one, `/v1/fundamentals` answers its 503.
    pub fundamentals: Option<Arc<fundamentals::FundamentalsService>>,
    /// MCP connection grants, when a database is configured.
    pub mcp_connections: Option<Arc<crate::mcp::connections::Authority>>,
    /// Terminal browser-control session hub, when configured.
    pub terminal_sessions: Option<Arc<crate::mcp::sessions::Hub>>,
}

impl Default for V1Options {
    /// Returns options with no venue list, no authentication, an empty
    /// catalog and candle-derived snapshots.
    fn default() -> Self {
        Self {
            venues: Vec::new(),
            auth: auth::AuthPolicy::default(),
            instruments: Arc::new(instruments::StaticDirectory::default()),
            snapshots: None,
            venue_snapshots: Vec::new(),
            stale_after_ms: DEFAULT_STALE_AFTER_MS,
            stream: stream::HubLimits::default(),
            venue_status: Vec::new(),
            metrics: Arc::new(MetricsRegistry::standard()),
            scripts: None,
            alerts: None,
            watchlists: None,
            stream_origins: Vec::new(),
            workspaces: None,
            screener: None,
            runs: None,
            multi_runs: None,
            groups: None,
            heatmap: None,
            market_intel: None,
            fundamentals: None,
            mcp_connections: None,
            terminal_sessions: None,
        }
    }
}

/// Returns the contract `OrderBook` of `instrument` at `depth`, or None
/// when the market serves no book for it.
pub async fn orderbook_contract(
    v1: &V1,
    instrument: &joseph_contracts::Instrument,
    depth: usize,
) -> Option<serde_json::Value> {
    let book = v1
        .market
        .books()?
        .snapshot(instrument.clone(), depth)
        .await
        .ok()?;
    serde_json::to_value(book).ok()
}

/// Services shared by the v1 handlers.
pub struct V1 {
    /// Read-only candle market.
    pub market: Market,
    /// Clock for `as_of_ms` and envelope times.
    pub clock: Arc<dyn Clock>,
    /// Enabled venues in search-rank order, or empty for no venue check.
    pub venues: Vec<Venue>,
    /// Bearer-token policy.
    pub auth: auth::AuthPolicy,
    /// Instrument catalog.
    pub instruments: Arc<dyn instruments::InstrumentDirectory>,
    /// Snapshot source.
    pub snapshots: Arc<dyn snapshot::SnapshotPort>,
    /// Age at which a snapshot is flagged stale, in milliseconds.
    pub stale_after_ms: u64,
    /// Market stream hub.
    pub hub: Arc<stream::StreamHub>,
    /// Venues listed by `/v1/venues`.
    pub venue_status: Vec<Arc<dyn venues::VenueStatusPort>>,
    /// Prometheus registry.
    pub metrics: Arc<MetricsRegistry>,
    /// Scripts application, when configured.
    pub scripts: Option<Arc<crate::scripts::ScriptsHost>>,
    /// Alerts application, when configured.
    pub alerts: Option<Arc<crate::alerts::AlertsHost>>,
    /// Saved watchlists, when configured.
    pub watchlists: Option<Arc<crate::watchlists::Watchlists>>,
    /// Cross-origin browser origins allowed on the market stream.
    pub stream_origins: Vec<String>,
    /// Terminal workspace sets, when configured.
    pub workspaces: Option<Arc<dyn joseph_market_store::WorkspaceStore>>,
    /// The screener, when configured.
    pub screener: Option<Arc<crate::screening::Screener>>,
    /// Persisted strategy backtest runs, when configured.
    pub runs: Option<Arc<dyn joseph_market_store::BacktestRunStore>>,
    /// The tenant's multi-instrument backtest runs, when configured.
    pub multi_runs: Option<Arc<multi_backtests::MultiRuns>>,
    /// Instrument groups application, when configured.
    pub groups: Option<Arc<crate::groups::Groups>>,
    /// Heatmap service, when configured.
    pub heatmap: Option<Arc<crate::heatmap::HeatmapService>>,
    /// Market-intel services, when configured.
    pub market_intel: Option<Arc<market_intel::MarketIntel>>,
    /// The delayed fundamentals board, when configured.
    pub fundamentals: Option<Arc<fundamentals::FundamentalsService>>,
    /// MCP connection grants, when configured.
    pub mcp_connections: Option<Arc<crate::mcp::connections::Authority>>,
    /// Terminal browser-control session hub, when configured.
    pub terminal_sessions: Option<Arc<crate::mcp::sessions::Hub>>,
}

impl V1 {
    /// Assembles the handlers' services from `market`, `clock` and `options`.
    pub fn new(market: Market, clock: Arc<dyn Clock>, options: V1Options) -> Arc<Self> {
        let snapshots = options.snapshots.unwrap_or_else(|| {
            let candles: Arc<dyn snapshot::SnapshotPort> = Arc::new(
                snapshot::CandleSnapshots::new(market.clone(), clock.clone()),
            );
            if options.venue_snapshots.is_empty() {
                return candles;
            }
            let router = options.venue_snapshots.into_iter().fold(
                joseph_market_core::snapshot::SnapshotRouter::new(candles),
                |router, (venue, provider)| router.route(venue, provider),
            );
            Arc::new(joseph_market_core::snapshot::BookTopSnapshots::new(
                Arc::new(router),
                market.books().cloned(),
                clock.clone(),
            ))
        });
        let hub = stream::StreamHub::new(market.clone(), clock.clone(), options.stream);
        Arc::new(Self {
            market,
            clock,
            venues: options.venues,
            auth: options.auth,
            instruments: options.instruments,
            snapshots,
            stale_after_ms: options.stale_after_ms,
            hub,
            venue_status: options.venue_status,
            metrics: options.metrics,
            scripts: options.scripts,
            alerts: options.alerts,
            watchlists: options.watchlists,
            stream_origins: options.stream_origins,
            workspaces: options.workspaces,
            screener: options.screener,
            runs: options.runs,
            multi_runs: options.multi_runs,
            groups: options.groups,
            heatmap: options.heatmap,
            market_intel: options.market_intel,
            fundamentals: options.fundamentals,
            mcp_connections: options.mcp_connections,
            terminal_sessions: options.terminal_sessions,
        })
    }

    /// Returns whether `venue` is enabled; every venue is when no list is set.
    pub fn venue_enabled(&self, venue: Venue) -> bool {
        self.venues.is_empty() || self.venues.contains(&venue)
    }

    /// Returns the Python service's 404 for a `venue` that is not enabled.
    pub fn check_venue(&self, venue: Venue) -> Result<(), V1Error> {
        if self.venue_enabled(venue) {
            Ok(())
        } else {
            Err(V1Error::not_found(format!("venue {venue} is not enabled")))
        }
    }
}
