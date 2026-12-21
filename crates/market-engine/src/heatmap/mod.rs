// SPDX-License-Identifier: MIT
//! Heatmaps: the stock, ETF and crypto overview boards of the Python
//! Market service's `market_data/app/heatmap*` modules, a port with the
//! same contracts, status codes, messages and disabled behavior.
//!
//! Every route requires a bearer token. A snapshot never waits longer
//! than a short budget: slow public sources keep loading in the
//! background and the response carries the cached or partial data with
//! `pending` set. Every metric that the answering sources cannot supply
//! is listed as unavailable with a reason; tiles never carry estimated
//! values.
//!
//! The entitled Binance spot and NIFTY 500 boards, the keyless CoinGecko
//! crypto coins and the S&P 500 over the licensed constituent file and the
//! keyless Yahoo board are wired through [`service::HeatmapSources`]. The
//! Nasdaq.com screener and the TWSE/TPEx open-data sources have no Rust
//! adapter; their data sets are reported exactly the way the Python
//! service reports them while those sources are unconfigured.

pub mod builders;
pub mod cache;
pub mod catalog;
pub mod coins;
pub mod licensed;
pub mod metrics;
pub mod models;
pub mod parts;
pub mod routes;
pub mod service;

pub use builders::{
    BinanceSpotBoard, CryptoCoins, Nifty500Board, NiftyOverviewPort, Sp500, SpotOverviewPort,
    YahooNiftyPort, YahooSp500Port, chart_index, coin_metrics,
};
pub use cache::{HeatmapError, SourceCache};
pub use catalog::{DatasetSpec, MAX_LIMIT, MetricSpec};
pub use coins::{Coin, CoinGeckoCoins, CoinSource};
pub use licensed::{LicensedSp500, MemberRow, Sp500Members};
pub use models::{
    GroupingId, HeatmapCatalog, HeatmapDataset, HeatmapGrouping, HeatmapMetric, HeatmapProvenance,
    HeatmapSnapshot, HeatmapTile, HeatmapType, MetricFormat, MetricScale, catalog_json,
    snapshot_json,
};
pub use parts::{Budget, InstrumentIndex, OverviewPort, Part};
pub use routes::routes;
pub use service::{BUDGET_S, Entitlements, HeatmapService, HeatmapSources, ServiceError};
