// SPDX-License-Identifier: MIT
//! Public heatmap contracts: data sets, metrics, tiles and provenance,
//! ported from the Python `market_data/app/heatmap_models.py` with the
//! contract's field order.
//!
//! Every metric value is a decimal string. A value that the selected
//! source cannot supply is absent from [`HeatmapTile::metrics`] and the
//! metric itself is listed with `available = false` and a reason, never
//! estimated.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Heatmap families: stocks, exchange-traded funds or crypto coins
/// (Python's `HeatmapType`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HeatmapType {
    /// Common stocks of an index or market.
    Stocks,
    /// Exchange-traded funds.
    Etfs,
    /// Crypto coins.
    Crypto,
}

impl HeatmapType {
    /// Every family in menu order.
    pub const ALL: [Self; 3] = [Self::Stocks, Self::Etfs, Self::Crypto];

    /// Returns the lowercase contract token of this family.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stocks => "stocks",
            Self::Etfs => "etfs",
            Self::Crypto => "crypto",
        }
    }
}

impl std::fmt::Display for HeatmapType {
    /// Writes the contract token to `formatter`.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Tile grouping: stock sector, ETF asset class or a flat map (Python's
/// `GroupingId`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum GroupingId {
    /// Stock sector grouping.
    #[serde(rename = "sector")]
    Sector,
    /// ETF asset-class grouping.
    #[serde(rename = "asset_class")]
    AssetClass,
    /// A flat map without groups.
    #[serde(rename = "none")]
    None,
}

/// Value format of a metric (Python's `HeatmapMetric.format`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MetricFormat {
    /// Currency amount.
    Currency,
    /// Percent.
    Percent,
    /// Plain number.
    Number,
    /// Ratio such as relative volume.
    Ratio,
}

/// Colour scale of a colour metric (Python's `HeatmapMetric.scale`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MetricScale {
    /// Red/grey/green diverging scale.
    Diverging,
    /// Single-hue intensity scale.
    Sequential,
}

/// One size or colour metric and whether the source supplies it (Python's
/// `HeatmapMetric`).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeatmapMetric {
    /// Stable metric id, e.g. `market_cap` or `change_1d`.
    pub id: String,
    /// Human label, e.g. `Change 1D, %`.
    pub label: String,
    /// Value format: currency amount, percent, plain number or ratio.
    pub format: MetricFormat,
    /// Colour scale of a colour metric; None for size metrics.
    pub scale: Option<MetricScale>,
    /// Whether at least the source can supply the metric.
    pub available: bool,
    /// Why the metric is unavailable, or None when available.
    pub reason: Option<String>,
}

/// A grouping option of the selected data set (Python's `HeatmapGrouping`).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeatmapGrouping {
    /// Grouping id.
    pub id: GroupingId,
    /// Human label, e.g. `Sector`.
    pub label: String,
    /// Whether tiles carry this grouping.
    pub available: bool,
    /// Why the grouping is unavailable, or None.
    pub reason: Option<String>,
}

/// A selectable data set: an index, a market or a coin universe (Python's
/// `HeatmapDataset`).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeatmapDataset {
    /// Stable id, e.g. `us_sp500` or `crypto_all`.
    pub id: String,
    /// Heatmap family.
    #[serde(rename = "type")]
    pub kind: HeatmapType,
    /// Human label, e.g. `S&P 500`.
    pub label: String,
    /// Menu section, e.g. `United States`, `Taiwan`, `Crypto`.
    pub section: String,
    /// Quote currency of prices and sizes (`USD` or `TWD`).
    pub currency: String,
    /// Tiles shown by default (the largest first).
    pub default_limit: i64,
    /// Whether the configured sources can serve it.
    pub available: bool,
    /// Why it is unavailable, or None.
    pub reason: Option<String>,
}

/// Every data set and the default per heatmap family (Python's
/// `HeatmapCatalog`).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeatmapCatalog {
    /// Data sets in menu order.
    pub datasets: Vec<HeatmapDataset>,
    /// Default data set id per heatmap family.
    pub defaults: BTreeMap<String, String>,
}

/// Where one part of the heatmap comes from (Python's `HeatmapProvenance`).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeatmapProvenance {
    /// What the source supplies, e.g. `Sector & market cap`.
    pub field: String,
    /// Source label, e.g. `Nasdaq.com screener (unofficial, delayed)`.
    pub source: String,
    /// When the source data was fetched or observed, UTC epoch
    /// milliseconds, or None when it is not loaded yet.
    pub as_of_ms: Option<i64>,
    /// Optional caveat such as `derived: shares x last price`.
    pub note: Option<String>,
}

/// One symbol of the map (Python's `HeatmapTile`).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeatmapTile {
    /// Unique key within the data set (ticker or coin id).
    pub key: String,
    /// Display ticker.
    pub symbol: String,
    /// Company, fund or coin name, or None.
    pub name: Option<String>,
    /// Sector (stocks), asset class (ETFs) or None (crypto).
    pub group: Option<String>,
    /// Industry within the sector, or None.
    pub industry: Option<String>,
    /// Listing exchange, or None.
    pub exchange: Option<String>,
    /// Canonical instrument to chart, or None when no configured venue
    /// lists it.
    pub instrument_id: Option<String>,
    /// Why no chart can open, or None.
    pub chart_unavailable_reason: Option<String>,
    /// Last price as a decimal string, or None.
    pub price: Option<String>,
    /// Optional completed daily closes, oldest first, as decimal strings
    /// in the same quote currency and price basis.
    pub spark: Option<Vec<String>>,
    /// Optional default-metric layout weight when a tile lacks a measured
    /// size. It is separate from displayed metrics.
    pub layout_weight: Option<String>,
    /// Available metric values by metric id (decimal strings); a missing
    /// key means the value is unavailable for this symbol.
    pub metrics: BTreeMap<String, String>,
    /// Quote observation or fetch time, or None.
    pub as_of_ms: Option<i64>,
    /// Per-symbol source problem, or None.
    pub error: Option<String>,
}

/// A heatmap of one data set with metric availability and provenance
/// (Python's `HeatmapSnapshot`).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HeatmapSnapshot {
    /// Heatmap family.
    #[serde(rename = "type")]
    pub kind: HeatmapType,
    /// Data set id.
    pub dataset: String,
    /// Data set label.
    pub dataset_label: String,
    /// Currency of prices and currency-valued metrics.
    pub currency: String,
    /// Tiles, largest default size first.
    pub tiles: Vec<HeatmapTile>,
    /// Members of the data set before the limit.
    pub universe_count: i64,
    /// Requested maximum tiles.
    pub limit: i64,
    /// Tiles with a price.
    pub priced_count: i64,
    /// Size-by options with availability.
    pub size_metrics: Vec<HeatmapMetric>,
    /// Colour-by options with availability.
    pub color_metrics: Vec<HeatmapMetric>,
    /// Group-by options with availability.
    pub groupings: Vec<HeatmapGrouping>,
    /// Default size metric id.
    pub default_size: String,
    /// Default colour metric id.
    pub default_color: String,
    /// Default grouping id.
    pub default_grouping: GroupingId,
    /// Source of each part of the data.
    pub provenance: Vec<HeatmapProvenance>,
    /// Per-source failures limiting the result.
    pub source_errors: BTreeMap<String, String>,
    /// True while a slow source is still loading; the client should poll
    /// again soon for fuller coverage.
    pub pending: bool,
    /// Response time, UTC epoch milliseconds.
    pub generated_at_ms: i64,
    /// True for synthetic DEMO data.
    pub demo: bool,
}

/// Converts a snapshot to its contract JSON value, keeping the declaration
/// order of every field.
pub fn snapshot_json(snapshot: &HeatmapSnapshot) -> Value {
    serde_json::to_value(snapshot).unwrap_or(Value::Null)
}

/// Converts a catalog to its contract JSON value, keeping the declaration
/// order of every field.
pub fn catalog_json(catalog: &HeatmapCatalog) -> Value {
    serde_json::to_value(catalog).unwrap_or(Value::Null)
}
