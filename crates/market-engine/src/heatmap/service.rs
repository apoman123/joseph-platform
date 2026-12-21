// SPDX-License-Identifier: MIT
//! Stock, ETF and crypto heatmaps over configured and keyless sources,
//! ported from the Python `market_data/app/heatmap.py`.
//!
//! A snapshot never waits longer than a short budget: slow public sources
//! keep loading in the background and the response carries the cached or
//! partial data with `pending` set. Every metric that the answering
//! sources cannot supply is listed as unavailable with a reason; tiles
//! never carry estimated values (a derived value, such as the licensed
//! S&P 500 capitalization, is labelled in the provenance).
//!
//! The Nasdaq.com screener and the TWSE/TPEx open-data sources have no
//! Rust adapter; their data sets are reported exactly the way the Python
//! service reports them while those sources are unconfigured.

use super::{
    builders::{BinanceSpotBoard, CryptoCoins, Nifty500Board, Sp500},
    catalog::{self, DatasetSpec},
    coins::CoinSource,
    licensed::Sp500Members,
    models::{GroupingId, HeatmapCatalog, HeatmapDataset, HeatmapSnapshot, HeatmapType},
    parts::{Budget, InstrumentIndex, OverviewPort, Part},
};
use joseph_contracts::Venue;
use joseph_market_core::Clock;
use joseph_market_feeds::overview::SpotBoard;
use joseph_market_feeds::upstox::NiftyBoard;
use joseph_market_feeds::yahoo::overview::Sp500Board;
use std::{collections::BTreeMap, sync::Arc};

/// Longest time a snapshot request waits for its sources (Python's
/// `BUDGET_S`).
pub const BUDGET_S: f64 = 4.0;
/// The reason of every metric the sources do not publish (Python's
/// `_DEFAULT_REASON`).
const DEFAULT_REASON: &str = "not available from the selected sources";
/// The reason of a data set whose public source is unconfigured, as the
/// Python builders' `unavailable` messages.
const DISABLED: &str = "public heatmap sources are disabled (DEMO-only engine)";
/// The refusal of the US ETF data set without Alpaca keys (Python's
/// `unavailable`).
const US_ETF_REASON: &str = "US ETF quotes need Alpaca keys (JOSEPH_ALPACA_KEY_ID, JOSEPH_ALPACA_SECRET_KEY); no keyless source lists ETF quotes";
/// The reason of a data set whose source cannot be served.
const DATASET_ERROR: &str = "dataset";

/// Configured sources, each omitted when disabled (Python's
/// `HeatmapSources`).
///
/// The Python service also holds the Nasdaq.com screener and the TWSE/TPEx
/// open-data sources; the Rust engine has no adapter for them, so those
/// slots do not exist here and their data sets report disabled.
#[derive(Clone, Default)]
pub struct HeatmapSources {
    /// Optional provider for the entitled Binance spot board.
    pub binance_spot: Option<Arc<dyn OverviewPort<Board = SpotBoard>>>,
    /// Optional provider for the entitled NIFTY 500 board.
    pub nifty: Option<Arc<dyn OverviewPort<Board = NiftyBoard>>>,
    /// Optional licensed S&P 500 constituent file source.
    pub sp500: Option<Arc<dyn Sp500Members>>,
    /// Optional keyless, delayed S&P 500 board (Yahoo); Alpaca wins when
    /// configured.
    pub sp500_yahoo: Option<Arc<dyn OverviewPort<Board = Sp500Board>>>,
    /// CoinGecko coin markets.
    pub coins: Option<Arc<dyn CoinSource>>,
}

/// Tenant identifiers authorized per protected data set (the Python
/// service's `__init__` tuples).
#[derive(Clone, Default)]
pub struct Entitlements {
    /// Tenants authorized to display the Binance board.
    pub binance: Vec<String>,
    /// Tenants authorized to display the NIFTY 500 board.
    pub nifty: Vec<String>,
    /// Tenants authorized to display licensed S&P 500 metadata.
    pub sp500: Vec<String>,
}

/// A refusal of the heatmap service, mapped by the routes to the v1 error
/// envelope (Python's `ValidationFailedError` and `ForbiddenError`).
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ServiceError {
    /// An unknown data set or one of another family: 422.
    #[error("{0}")]
    Validation(String),
    /// The tenant cannot display an entitlement-protected overview: 403.
    #[error("{0}")]
    Forbidden(String),
}

impl ServiceError {
    /// Returns the plain-language message.
    pub fn message(&self) -> &str {
        match self {
            Self::Validation(message) | Self::Forbidden(message) => message,
        }
    }
}

/// Builds heatmaps from the configured feeds and public sources (Python's
/// `HeatmapService`).
pub struct HeatmapService {
    index: Arc<InstrumentIndex>,
    crypto: CryptoCoins,
    sp500: Sp500,
    binance_board: Option<BinanceSpotBoard>,
    nifty_board: Option<Nifty500Board>,
    entitled: BTreeMap<String, Vec<String>>,
    clock: Arc<dyn Clock>,
    budget_s: f64,
}

/// Tells whether `dataset_id` names one of the two entitled overview
/// boards, which the Python service keeps in its `_boards` dict.
fn is_board(dataset_id: &str) -> bool {
    dataset_id == catalog::BINANCE_SPOT_DATASET || dataset_id == catalog::NIFTY_500_DATASET
}

impl HeatmapService {
    /// Wires the builders.
    ///
    /// # Arguments
    ///
    /// * `directory` - instrument catalog of the configured venues.
    /// * `venues` - enabled venues in search-rank order.
    /// * `clock` - time source of the caches.
    /// * `sources` - public sources; None disables them.
    /// * `budget_s` - longest wait per snapshot, in seconds.
    /// * `entitlements` - tenant identifiers authorized per protected data
    ///   set. A data set is protected only while its licensed source is
    ///   configured; without one it is disabled (licensed boards) or
    ///   served from public data (S&P 500).
    pub fn new(
        directory: Arc<dyn crate::api::instruments::InstrumentDirectory>,
        venues: Vec<Venue>,
        clock: Arc<dyn Clock>,
        sources: Option<HeatmapSources>,
        budget_s: f64,
        entitlements: Entitlements,
    ) -> Self {
        let sources = sources.unwrap_or_default();
        let index = Arc::new(InstrumentIndex::new(directory, venues, clock.clone()));
        let crypto = CryptoCoins::new(sources.coins.clone(), index.clone(), clock.clone());
        let sp500 = Sp500::new(
            sources.sp500.clone(),
            sources.sp500_yahoo.clone(),
            clock.clone(),
        );
        let binance_board = sources
            .binance_spot
            .clone()
            .map(|provider| BinanceSpotBoard::new(provider, index.clone(), clock.clone()));
        let nifty_board = sources
            .nifty
            .clone()
            .map(|provider| Nifty500Board::new(provider, clock.clone()));
        let mut entitled: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if sources.binance_spot.is_some() {
            entitled.insert(
                catalog::BINANCE_SPOT_DATASET.to_owned(),
                entitlements.binance,
            );
        }
        if sources.nifty.is_some() {
            entitled.insert(catalog::NIFTY_500_DATASET.to_owned(), entitlements.nifty);
        }
        if sources.sp500.is_some() {
            entitled.insert("us_sp500".to_owned(), entitlements.sp500);
        }
        Self {
            index,
            crypto,
            sp500,
            binance_board,
            nifty_board,
            entitled,
            clock,
            budget_s,
        }
    }

    /// Checks a tenant's entitlement to a data set (Python's `_denied`).
    ///
    /// The catalogue and the snapshot both use this check, so a data set
    /// listed as available is never refused, and the reverse.
    fn denied(&self, spec: &DatasetSpec, tenant_id: Option<&str>) -> Option<String> {
        let tenants = self.entitled.get(spec.id)?;
        if tenant_id.is_some_and(|tenant| tenants.iter().any(|seen| seen.as_str() == tenant)) {
            return None;
        }
        Some(format!(
            "{} overview is unavailable for this tenant",
            spec.label
        ))
    }

    /// Tells whether the source of one of the two entitled boards exists.
    fn board_present(&self, dataset_id: &str) -> bool {
        match dataset_id {
            catalog::BINANCE_SPOT_DATASET => self.binance_board.is_some(),
            catalog::NIFTY_500_DATASET => self.nifty_board.is_some(),
            _ => false,
        }
    }

    /// Explains why a data set cannot be served (Python's `_reason`).
    fn reason(&self, spec: &DatasetSpec, tenant_id: Option<&str>) -> Option<String> {
        if is_board(spec.id) {
            if !self.board_present(spec.id) {
                return Some(format!("{} overview source is disabled", spec.label));
            }
            return self.denied(spec, tenant_id);
        }
        if let Some(denied) = self.denied(spec, tenant_id) {
            return Some(denied);
        }
        if spec.kind == HeatmapType::Crypto {
            return self.crypto.unavailable();
        }
        if spec.currency == "TWD" {
            // The TWSE/TPEx open-data sources have no Rust adapter.
            return Some(DISABLED.to_owned());
        }
        if spec.kind == HeatmapType::Etfs {
            return Some(US_ETF_REASON.to_owned());
        }
        if spec.id == "us_sp500" && self.sp500.configured() {
            return None;
        }
        // The Nasdaq.com screener source has no Rust adapter.
        Some(DISABLED.to_owned())
    }

    /// Chooses the default data set of a family (Python's `_default`):
    /// the preferred data set when available, else the first available
    /// one. When none is available, the preferred one, or the first one
    /// the tenant may display if the preferred one is refused, so a
    /// request without a data set is not refused.
    fn default_dataset(&self, kind: HeatmapType, tenant_id: Option<&str>) -> String {
        let preferred = catalog::default_dataset(kind);
        let spec = catalog::dataset(preferred);
        if let Some(spec) = spec
            && self.reason(spec, tenant_id).is_none()
        {
            return preferred.to_owned();
        }
        let rows: Vec<&DatasetSpec> = catalog::DATASETS
            .iter()
            .filter(|row| row.kind == kind)
            .collect();
        for row in &rows {
            if self.reason(row, tenant_id).is_none() {
                return row.id.to_owned();
            }
        }
        if let Some(spec) = spec
            && self.denied(spec, tenant_id).is_none()
        {
            return preferred.to_owned();
        }
        for row in &rows {
            if self.denied(row, tenant_id).is_none() {
                return row.id.to_owned();
            }
        }
        preferred.to_owned()
    }

    /// Lists every data set with its availability (Python's `catalog`).
    pub fn catalog(&self, tenant_id: Option<&str>) -> HeatmapCatalog {
        let datasets: Vec<HeatmapDataset> = catalog::DATASETS
            .iter()
            .map(|row| {
                let reason = self.reason(row, tenant_id);
                HeatmapDataset {
                    id: row.id.to_owned(),
                    kind: row.kind,
                    label: row.label.to_owned(),
                    section: row.section.to_owned(),
                    currency: row.currency.to_owned(),
                    default_limit: row.default_limit,
                    available: reason.is_none(),
                    reason,
                }
            })
            .collect();
        let mut defaults = BTreeMap::new();
        for kind in HeatmapType::ALL {
            defaults.insert(
                kind.as_str().to_owned(),
                self.default_dataset(kind, tenant_id),
            );
        }
        HeatmapCatalog { datasets, defaults }
    }

    /// Runs the builder of a data set (Python's `_build`). The Python
    /// service also dispatches to the TWSE/TPEx and Nasdaq screener
    /// builders; their data sets are never available here, so those
    /// branches are unreachable and answer empty.
    async fn build(&self, spec: &DatasetSpec, limit: i64, budget: &Budget) -> Part {
        if spec.id == catalog::BINANCE_SPOT_DATASET
            && let Some(board) = &self.binance_board
        {
            return board.build(limit, budget).await;
        }
        if spec.id == catalog::NIFTY_500_DATASET
            && let Some(board) = &self.nifty_board
        {
            return board.build(limit, budget).await;
        }
        if spec.kind == HeatmapType::Crypto {
            return self.crypto.coins(spec.id, limit, budget).await;
        }
        if spec.id == "us_sp500" {
            return self.sp500.stocks(limit, budget).await;
        }
        Part::new()
    }

    /// Builds a heatmap of one data set within the time budget (Python's
    /// `snapshot`): tiles (largest default size first), metric
    /// availability, coverage and provenance.
    ///
    /// # Errors
    ///
    /// Returns [`ServiceError::Validation`] for an unknown data set or one
    /// of another family, and [`ServiceError::Forbidden`] when this tenant
    /// cannot display an entitlement-protected overview.
    pub async fn snapshot(
        &self,
        kind: HeatmapType,
        dataset: Option<&str>,
        limit: Option<i64>,
        tenant_id: Option<&str>,
    ) -> Result<HeatmapSnapshot, ServiceError> {
        let fallback = self.default_dataset(kind, tenant_id);
        let spec = catalog::dataset(dataset.unwrap_or(fallback.as_str()));
        let Some(spec) = spec.filter(|spec| spec.kind == kind) else {
            let named = dataset
                .map(crate::api::error::py_repr)
                .unwrap_or_else(|| "None".to_owned());
            return Err(ServiceError::Validation(format!(
                "unknown {} heatmap data set {named}",
                kind.as_str()
            )));
        };
        let mut size = limit
            .filter(|limit| *limit != 0)
            .unwrap_or(spec.default_limit)
            .min(catalog::MAX_LIMIT);
        let binance = spec.id == catalog::BINANCE_SPOT_DATASET;
        if let Some(denied) = self.denied(spec, tenant_id) {
            return Err(ServiceError::Forbidden(denied));
        }
        if is_board(spec.id) {
            size = size.min(spec.default_limit);
        }
        let budget = Budget::new(self.budget_s);
        let mut part = match self.reason(spec, tenant_id) {
            Some(reason) => {
                let mut part = Part::new();
                part.source_errors.insert(DATASET_ERROR.to_owned(), reason);
                part
            }
            None => self.build(spec, size, &budget).await,
        };
        let default_size = if binance {
            catalog::BINANCE_SPOT_SIZE.to_owned()
        } else {
            part.default_size
                .take()
                .unwrap_or_else(|| catalog::default_size(kind).to_owned())
        };
        let size_specs: &[catalog::MetricSpec] = if binance {
            &catalog::BINANCE_SPOT_SIZES
        } else {
            catalog::sizes(kind)
        };
        let color_specs: &[catalog::MetricSpec] = if binance {
            &catalog::BINANCE_SPOT_COLORS
        } else {
            catalog::colors(kind)
        };
        let tiles = super::parts::rank(std::mem::take(&mut part.tiles), &default_size);
        let mut unavailable: BTreeMap<String, String> = BTreeMap::new();
        for spec_row in size_specs.iter().chain(color_specs.iter()) {
            if spec_row.id == catalog::MONO {
                continue;
            }
            if !tiles
                .iter()
                .any(|tile| tile.metrics.contains_key(spec_row.id))
            {
                unavailable.insert(
                    spec_row.id.to_owned(),
                    part.reasons
                        .get(spec_row.id)
                        .cloned()
                        .unwrap_or_else(|| DEFAULT_REASON.to_owned()),
                );
            }
        }
        if kind == HeatmapType::Etfs {
            unavailable.insert(
                "aum".to_owned(),
                "fund assets under management are not available from free data sources".to_owned(),
            );
        }
        let grouping = catalog::default_grouping(kind);
        let mut grouping_reasons: BTreeMap<String, String> = BTreeMap::new();
        if grouping != GroupingId::None
            && !tiles.iter().any(|tile| {
                tile.group
                    .as_deref()
                    .is_some_and(|group: &str| !group.is_empty())
            })
        {
            grouping_reasons.insert(
                catalog::grouping_key(grouping).to_owned(),
                "no tile carries a group".to_owned(),
            );
        }
        let priced_count = tiles.iter().filter(|tile| tile.price.is_some()).count() as i64;
        Ok(HeatmapSnapshot {
            kind,
            dataset: spec.id.to_owned(),
            dataset_label: spec.label.to_owned(),
            currency: spec.currency.to_owned(),
            tiles,
            universe_count: part.universe_count,
            limit: size,
            priced_count,
            size_metrics: catalog::metric_rows(size_specs, &unavailable),
            color_metrics: catalog::metric_rows(color_specs, &unavailable),
            groupings: catalog::groupings(kind, &grouping_reasons),
            default_size,
            default_color: "change_1d".to_owned(),
            default_grouping: grouping,
            provenance: std::mem::take(&mut part.provenance),
            source_errors: std::mem::take(&mut part.source_errors),
            pending: part.pending,
            generated_at_ms: self.clock.now_ms() as i64,
            demo: false,
        })
    }

    /// Cancels background loads and closes the sources (Python's
    /// `close`).
    pub async fn close(&self) {
        self.crypto.close().await;
        if let Some(board) = &self.binance_board {
            board.close().await;
        }
        if let Some(board) = &self.nifty_board {
            board.close().await;
        }
        self.sp500.close().await;
        self.index.close().await;
    }
}
