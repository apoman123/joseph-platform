// SPDX-License-Identifier: MIT
//! Axum HTTP and WebSocket adapters for the OpenTern migration slice.

pub mod alerts;
pub mod api;
pub mod cache;
pub mod catalog;
pub mod cors;
pub mod demo;
pub mod fixture;
pub mod groups;
pub mod heatmap;
pub mod mcp;
pub mod metrics;
mod orderbook;
pub mod recorded_minutes;
pub mod recorder;
pub mod screening;
pub mod scripts;
pub mod serving;
pub mod venue_status;
pub mod watchlists;

use api::{V1, V1Options};
use axum::{
    Json, Router,
    extract::{FromRef, Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use joseph_market_core::{Clock, Market, MarketError};
use joseph_market_feeds::overview::{BinanceSpotOverview, SpotBoard};
use joseph_market_feeds::upstox::{NiftyBoard, NiftyOverview};
use joseph_market_feeds::yahoo::overview::{Sp500Board, YahooOverview};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// Supplies real UTC epoch milliseconds to production transport adapters.
pub struct SystemClock;

impl Clock for SystemClock {
    /// Returns elapsed milliseconds since the Unix epoch, or zero before it.
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
}

/// Services and static assets available to the local migration server.
#[derive(Clone)]
struct App {
    /// Clock used for the spike configuration.
    clock: Arc<dyn Clock>,
    /// Directory containing generated JavaScript and Wasm assets.
    wasm_dir: PathBuf,
    /// True when the market uses synthetic fixtures.
    fixture_mode: bool,
    /// Services of the v1 REST and WebSocket handlers.
    v1: Arc<V1>,
}

impl FromRef<App> for Arc<metrics::MetricsRegistry> {
    /// Returns the metrics registry of `app`.
    fn from_ref(app: &App) -> Self {
        app.v1.metrics.clone()
    }
}

impl FromRef<App> for Arc<V1> {
    /// Returns the v1 services of `app`.
    fn from_ref(app: &App) -> Self {
        app.v1.clone()
    }
}

/// Mounts the v1 routes with default options, the fixture overviews and
/// the browser spike.
pub fn router(
    market: Market,
    clock: Arc<dyn Clock>,
    wasm_dir: PathBuf,
    fixture_mode: bool,
) -> Router {
    router_with(market, clock, wasm_dir, fixture_mode, V1Options::default())
}

/// Mounts the v1 routes configured by `options`, the fixture overviews and
/// the browser spike. Unknown routes answer with the v1 error envelope.
pub fn router_with(
    market: Market,
    clock: Arc<dyn Clock>,
    wasm_dir: PathBuf,
    fixture_mode: bool,
    options: V1Options,
) -> Router {
    app_with(market, clock, wasm_dir, fixture_mode, options).0
}

/// Mounts the routes like [`router_with`] and also returns the v1 services,
/// which the background jobs (strategy activations, signal delivery) use.
pub fn app_with(
    market: Market,
    clock: Arc<dyn Clock>,
    wasm_dir: PathBuf,
    fixture_mode: bool,
    options: V1Options,
) -> (Router, Arc<V1>) {
    let v1 = V1::new(market, clock.clone(), options);
    let app = App {
        clock,
        wasm_dir,
        fixture_mode,
        v1: v1.clone(),
    };
    let router = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/app.js"),
                )
            }),
        )
        .route(
            "/app.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../web/app.css"),
                )
            }),
        )
        .route("/wasm/{file}", get(wasm_asset))
        .route("/spike/config", get(config))
        .route("/spike/overview", get(overview))
        .route("/health", get(health))
        .route("/metrics", get(metrics::endpoint))
        .route("/v1/venues", get(api::venues::list))
        .route(
            "/v1/scripts",
            get(api::scripts::list).post(api::scripts::create),
        )
        .route("/v1/scripts/import", post(api::scripts::import))
        .route("/v1/scripts/validate", post(api::scripts::validate))
        .route(
            "/v1/scripts/run-batch/stream",
            post(api::scripts::stream_batch),
        )
        .route(
            "/v1/scripts/{script_id}",
            get(api::scripts::get_script).delete(api::scripts::archive),
        )
        .route(
            "/v1/scripts/{script_id}/versions",
            get(api::scripts::versions).post(api::scripts::save_version),
        )
        .route(
            "/v1/scripts/{script_id}/versions/{version}",
            get(api::scripts::get_version),
        )
        .route("/v1/scripts/catalog", get(api::scripts::catalog))
        .route(
            "/v1/scripts/catalog/{script_id}",
            get(api::scripts::catalog_script),
        )
        .route("/v1/scripts/run-batch", post(api::scripts::run_batch))
        .route("/v1/scripts/{script_id}/run", post(api::scripts::run))
        .route(
            "/v1/scripts/{script_id}/scan",
            post(api::scripts::scan_with),
        )
        .route("/v1/script-scans", post(api::scripts::scan))
        .route(
            "/v1/script-scans/{job_id}",
            get(api::scripts::scan_progress),
        )
        .route(
            "/v1/script-scans/{job_id}/cancel",
            post(api::scripts::scan_cancel),
        )
        .route(
            "/v1/strategy-activations",
            get(api::activations::list).post(api::activations::create),
        )
        .route(
            "/v1/strategy-activations/{activation_id}",
            get(api::activations::get).delete(api::activations::delete),
        )
        .route(
            "/v1/strategy-activations/{activation_id}/pause",
            post(api::activations::pause),
        )
        .route(
            "/v1/strategy-activations/{activation_id}/resume",
            post(api::activations::resume),
        )
        .route("/v1/signals", get(api::activations::signals))
        .route("/v1/candles", get(api::candles::candles))
        .route(
            "/v1/calendars/{calendar_id}/sessions",
            get(api::calendars::sessions),
        )
        .route("/v1/market/orderbook", get(orderbook::orderbook))
        .route("/v1/instruments", get(api::instruments::list))
        .route("/v1/market/snapshot", get(api::snapshot::snapshot))
        .route("/v1/market/snapshots", get(api::snapshot::snapshots))
        .route("/v1/stream/market", get(api::stream::upgrade))
        .merge(api::alerts::routes())
        .merge(api::watchlists::routes())
        .merge(api::screening::routes())
        .merge(api::workspaces::routes())
        .merge(api::backtests::routes())
        .merge(api::multi_backtests::routes())
        .merge(api::backtest_analytics::routes())
        .merge(api::market_intel::routes())
        .merge(api::fundamentals::routes())
        .merge(groups::routes())
        .merge(heatmap::routes())
        .merge(mcp::routes())
        .fallback(api::error::not_found)
        .method_not_allowed_fallback(api::error::method_not_allowed)
        .route_layer(axum::middleware::from_fn_with_state(
            app.v1.auth.clone(),
            api::auth::require_principal,
        ))
        .layer(axum::middleware::from_fn_with_state(
            app.v1.metrics.clone(),
            metrics::count_requests,
        ))
        .with_state(app);
    (router, v1)
}

/// Reports liveness (`GET /health`, public): `status`, `service`,
/// `version`, `demo_only` and the feed state of each venue that reports
/// its health, like the Python Market service.
async fn health(State(app): State<App>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "joseph-market-engine",
        "version": env!("CARGO_PKG_VERSION"),
        "demo_only": app.fixture_mode,
        "venues": api::venues::states(&app.v1),
    }))
}

/// Generated files of the Rust Terminal app and their media types.
const TERMINAL_ASSETS: [(&str, &str); 4] = [
    ("index.html", "text/html; charset=utf-8"),
    ("app.css", "text/css"),
    ("terminal_app.js", "text/javascript"),
    ("terminal_app_bg.wasm", "application/wasm"),
];

/// Serves the Rust/Wasm Terminal built into `dir` (see
/// `tools/build-terminal-app.sh`) under `/terminal/`. Only the app's
/// allowlisted files are served; it talks to the same origin's v1 API.
pub fn with_rust_terminal(app: Router, dir: PathBuf) -> Router {
    let index_dir = dir.clone();
    app.route(
        "/terminal",
        get(|| async { axum::response::Redirect::permanent("/terminal/") }),
    )
    .route(
        "/terminal/",
        get(move || terminal_asset(index_dir.clone(), "index.html".into())),
    )
    .route(
        "/terminal/{file}",
        get(move |Path(file): Path<String>| terminal_asset(dir.clone(), file)),
    )
}

/// Returns the allowlisted Terminal `file` from `dir`, or 404 when it is
/// unknown or has yet to be built.
async fn terminal_asset(dir: PathBuf, file: String) -> Response {
    let Some((name, content_type)) = TERMINAL_ASSETS.iter().find(|(name, _)| *name == file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(dir.join(name)).await {
        Ok(content) => (
            [
                (header::CONTENT_TYPE, *content_type),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            content,
        )
            .into_response(),
        Err(_) => (
            StatusCode::NOT_FOUND,
            "Build the Rust Terminal first: tools/build-terminal-app.sh",
        )
            .into_response(),
    }
}

/// Adds the Binance board to an internal Market helper router. The caller
/// binds this router to loopback and enforces tenant entitlements in Market.
pub fn with_binance_spot_overview(app: Router, overview: Arc<BinanceSpotOverview>) -> Router {
    app.route(
        "/internal/v1/overview/binance-spot",
        get(move || spot_overview(overview.clone())),
    )
}

/// Returns the ranked board or a v1 upstream failure to the calling Market service.
async fn spot_overview(overview: Arc<BinanceSpotOverview>) -> Result<Json<SpotBoard>, ApiError> {
    Ok(Json(overview.snapshot().await?))
}

/// Source of the NIFTY 500 board.
#[derive(Clone)]
pub enum NiftyFeed {
    /// Licensed membership file and Upstox quotes (credentialed).
    Upstox(Arc<NiftyOverview>),
    /// Public NIFTY 500 list and Yahoo's delayed prices (keyless, opt-in).
    Yahoo(Arc<YahooOverview>),
}

impl NiftyFeed {
    /// Returns the current board of the configured source.
    async fn snapshot(&self) -> Result<NiftyBoard, MarketError> {
        match self {
            Self::Upstox(overview) => overview.snapshot().await,
            Self::Yahoo(overview) => overview.nifty500().await,
        }
    }
}

/// Which source a credentialed feed and the Yahoo switch select.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Choice {
    /// The credentialed or licensed source.
    Credentialed,
    /// Yahoo's keyless, delayed source.
    Yahoo,
    /// No source.
    Off,
}

/// Chooses the source of a market: the credentialed one when it is
/// `configured`, else Yahoo when `yahoo_enabled`, else none. A credentialed
/// source always wins over Yahoo.
pub const fn choose(configured: bool, yahoo_enabled: bool) -> Choice {
    if configured {
        Choice::Credentialed
    } else if yahoo_enabled {
        Choice::Yahoo
    } else {
        Choice::Off
    }
}

/// Adds the NIFTY 500 source to the private loopback feed helper.
pub fn with_nifty_overview(app: Router, feed: NiftyFeed) -> Router {
    app.route(
        "/internal/v1/overview/nifty500",
        get(move || nifty_overview(feed.clone())),
    )
}

/// Returns the entitled NIFTY snapshot or a versioned provider error to Market.
async fn nifty_overview(feed: NiftyFeed) -> Result<Json<NiftyBoard>, ApiError> {
    Ok(Json(feed.snapshot().await?))
}

/// Adds the keyless S&P 500 board (Yahoo, delayed) to the private loopback
/// feed helper. Market applies the S&P 500 data-set rules.
pub fn with_sp500_overview(app: Router, overview: Arc<YahooOverview>) -> Router {
    app.route(
        "/internal/v1/overview/sp500",
        get(move || sp500_overview(overview.clone())),
    )
}

/// Returns the S&P 500 snapshot or a versioned provider error to Market.
async fn sp500_overview(overview: Arc<YahooOverview>) -> Result<Json<Sp500Board>, ApiError> {
    Ok(Json(overview.sp500().await?))
}

/// Describes whether the chart source is synthetic and provides its current time.
async fn config(State(app): State<App>) -> Json<Value> {
    Json(json!({"fixture": app.fixture_mode, "now_ms": app.clock.now_ms()}))
}

/// Serves the fixed, synthetic three-board snapshot for the browser spike.
async fn overview() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/json")],
        include_str!("../fixtures/overview.json"),
    )
}

/// Serves an allowlisted generated asset or reports that it has yet to be built.
async fn wasm_asset(State(app): State<App>, Path(file): Path<String>) -> Response {
    let content_type = match file.as_str() {
        "terminal_web.js" => "text/javascript",
        "terminal_web_bg.wasm" => "application/wasm",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    match tokio::fs::read(app.wasm_dir.join(file)).await {
        Ok(content) => ([(header::CONTENT_TYPE, content_type)], content).into_response(),
        Err(_) => (
            StatusCode::NOT_FOUND,
            "Build the terminal Wasm assets first",
        )
            .into_response(),
    }
}

/// Failure returned by the local HTTP adapter.
#[derive(Debug)]
struct ApiError(MarketError);

impl From<MarketError> for ApiError {
    /// Wraps a market error as an HTTP adapter error.
    fn from(err: MarketError) -> Self {
        Self(err)
    }
}

impl IntoResponse for ApiError {
    /// Builds the v1 error envelope without exposing provider or parser details.
    fn into_response(self) -> Response {
        api::error::V1Error::from(self.0).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A credentialed or licensed source beats Yahoo; Yahoo serves only when
    /// enabled; nothing serves by default.
    #[test]
    fn credentialed_sources_beat_yahoo() {
        assert_eq!(choose(true, true), Choice::Credentialed);
        assert_eq!(choose(true, false), Choice::Credentialed);
        assert_eq!(choose(false, true), Choice::Yahoo);
        assert_eq!(choose(false, false), Choice::Off);
    }
}
