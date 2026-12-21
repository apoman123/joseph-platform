// SPDX-License-Identifier: MIT
//! Heatmap data sets and the size, colour and grouping options per family,
//! ported from the Python `market_data/app/heatmap_catalog.py`.
//!
//! The options follow the common heatmap use cases: stocks of an index or
//! a market sized by market capitalization, ETFs by assets (unavailable
//! from free sources) or turnover, and crypto coins by market
//! capitalization; colour by price change or performance. Availability is
//! decided per response from the sources that actually answered.

use super::models::{
    GroupingId, HeatmapGrouping, HeatmapMetric, HeatmapType, MetricFormat, MetricScale,
};

/// Equal tile sizes; the size metric then only orders the tiles (Python's
/// `MONO`).
pub const MONO: &str = "mono";

/// Largest accepted `limit` (Python's `MAX_LIMIT`).
pub const MAX_LIMIT: i64 = 2000;

/// A metric definition (Python's `MetricSpec`).
#[derive(Clone, Copy, Debug)]
pub struct MetricSpec {
    /// Stable metric id.
    pub id: &'static str,
    /// Human label.
    pub label: &'static str,
    /// Value format.
    pub format: MetricFormat,
    /// Colour scale for colour metrics, else None.
    pub scale: Option<MetricScale>,
}

/// A data set definition (Python's `DatasetSpec`).
#[derive(Clone, Copy, Debug)]
pub struct DatasetSpec {
    /// Stable data set id.
    pub id: &'static str,
    /// Heatmap family.
    pub kind: HeatmapType,
    /// Human label.
    pub label: &'static str,
    /// Menu section.
    pub section: &'static str,
    /// Quote currency.
    pub currency: &'static str,
    /// Default (and largest useful) tile count.
    pub default_limit: i64,
}

const fn metric(id: &'static str, label: &'static str, format: MetricFormat) -> MetricSpec {
    MetricSpec {
        id,
        label,
        format,
        scale: None,
    }
}

const fn coloured(
    id: &'static str,
    label: &'static str,
    format: MetricFormat,
    scale: MetricScale,
) -> MetricSpec {
    MetricSpec {
        id,
        label,
        format,
        scale: Some(scale),
    }
}

const VOLUME_SIZES: [MetricSpec; 6] = [
    metric("volume_1d", "Volume 1D", MetricFormat::Number),
    metric("volume_1w", "Volume 1W", MetricFormat::Number),
    metric("volume_1m", "Volume 1M", MetricFormat::Number),
    metric(
        "turnover_1d",
        "Price \u{d7} Volume (Turnover) 1D",
        MetricFormat::Currency,
    ),
    metric(
        "turnover_1w",
        "Price \u{d7} Volume (Turnover) 1W",
        MetricFormat::Currency,
    ),
    metric(
        "turnover_1m",
        "Price \u{d7} Volume (Turnover) 1M",
        MetricFormat::Currency,
    ),
];

/// Stock size options; market cap is the default (Python's `STOCK_SIZES`).
pub const STOCK_SIZES: [MetricSpec; 8] = [
    metric("market_cap", "Market cap", MetricFormat::Currency),
    VOLUME_SIZES[0],
    VOLUME_SIZES[1],
    VOLUME_SIZES[2],
    VOLUME_SIZES[3],
    VOLUME_SIZES[4],
    VOLUME_SIZES[5],
    metric(MONO, "Mono size", MetricFormat::Number),
];

/// ETF size options; AUM is unavailable from free sources (Python's
/// `ETF_SIZES`).
pub const ETF_SIZES: [MetricSpec; 8] = [
    metric("aum", "Assets under management", MetricFormat::Currency),
    VOLUME_SIZES[0],
    VOLUME_SIZES[1],
    VOLUME_SIZES[2],
    VOLUME_SIZES[3],
    VOLUME_SIZES[4],
    VOLUME_SIZES[5],
    metric(MONO, "Mono size", MetricFormat::Number),
];

/// Crypto size options; market cap is the default (Python's `CRYPTO_SIZES`).
pub const CRYPTO_SIZES: [MetricSpec; 4] = [
    metric("market_cap", "Market cap", MetricFormat::Currency),
    metric(
        "fd_market_cap",
        "Fully diluted market cap",
        MetricFormat::Currency,
    ),
    metric(
        "volume_usd_24h",
        "Volume in USD 24h",
        MetricFormat::Currency,
    ),
    metric(MONO, "Mono size", MetricFormat::Number),
];

/// Binance spot USDT overview in rolling quote turnover order (Python's
/// `BINANCE_SPOT_DATASET`).
pub const BINANCE_SPOT_DATASET: &str = "crypto_binance_usdt";
/// NIFTY 500 constituents with licensed NSE market observations (Python's
/// `NIFTY_500_DATASET`).
pub const NIFTY_500_DATASET: &str = "in_nifty500";
/// Size metric for rolling 24-hour turnover, in USDT (Python's
/// `BINANCE_SPOT_SIZE`).
pub const BINANCE_SPOT_SIZE: &str = "quote_volume_24h";

/// Size controls for the Binance spot overview (Python's
/// `BINANCE_SPOT_SIZES`).
pub const BINANCE_SPOT_SIZES: [MetricSpec; 2] = [
    metric(
        BINANCE_SPOT_SIZE,
        "Quote turnover 24h",
        MetricFormat::Currency,
    ),
    metric(MONO, "Mono size", MetricFormat::Number),
];

const PERFORMANCE: [MetricSpec; 6] = [
    coloured(
        "perf_1w",
        "Performance 1W, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "perf_1m",
        "Performance 1M, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "perf_3m",
        "Performance 3M, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "perf_6m",
        "Performance 6M, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "perf_ytd",
        "Performance YTD, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "perf_1y",
        "Performance 1Y, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
];

/// Stock and ETF colour options; daily change is the default (Python's
/// `STOCK_COLORS`).
pub const STOCK_COLORS: [MetricSpec; 14] = [
    coloured(
        "change_1d",
        "Change 1D, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "change_1h",
        "Change 1h, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "change_4h",
        "Change 4h, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    PERFORMANCE[0],
    PERFORMANCE[1],
    PERFORMANCE[2],
    PERFORMANCE[3],
    PERFORMANCE[4],
    PERFORMANCE[5],
    coloured(
        "premarket_change",
        "Pre-market change, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "postmarket_change",
        "Post-market change, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "relative_volume",
        "Relative volume",
        MetricFormat::Ratio,
        MetricScale::Sequential,
    ),
    coloured(
        "volatility_1d",
        "Volatility 1D, %",
        MetricFormat::Percent,
        MetricScale::Sequential,
    ),
    coloured(
        "gap",
        "Gap, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
];

/// Crypto colour options; the 24-hour change is the default (Python's
/// `CRYPTO_COLORS`).
pub const CRYPTO_COLORS: [MetricSpec; 10] = [
    coloured(
        "change_1d",
        "Change 24h, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "change_1h",
        "Change 1h, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    coloured(
        "change_4h",
        "Change 4h, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    PERFORMANCE[0],
    PERFORMANCE[1],
    PERFORMANCE[2],
    PERFORMANCE[3],
    PERFORMANCE[4],
    PERFORMANCE[5],
    coloured(
        "volatility_1d",
        "Volatility 24h, %",
        MetricFormat::Percent,
        MetricScale::Sequential,
    ),
];

/// Return windows for the Binance spot overview (Python's
/// `BINANCE_SPOT_COLORS`).
pub const BINANCE_SPOT_COLORS: [MetricSpec; 7] = [
    coloured(
        "change_1d",
        "Change since UTC open, %",
        MetricFormat::Percent,
        MetricScale::Diverging,
    ),
    PERFORMANCE[0],
    PERFORMANCE[1],
    PERFORMANCE[2],
    PERFORMANCE[3],
    PERFORMANCE[4],
    PERFORMANCE[5],
];

/// Every data set in menu order (Python's `DATASETS`).
pub const DATASETS: [DatasetSpec; 15] = [
    DatasetSpec {
        id: "us_sp500",
        kind: HeatmapType::Stocks,
        label: "S&P 500",
        section: "United States",
        currency: "USD",
        default_limit: 510,
    },
    DatasetSpec {
        id: "us_nasdaq100",
        kind: HeatmapType::Stocks,
        label: "Nasdaq 100",
        section: "United States",
        currency: "USD",
        default_limit: 110,
    },
    DatasetSpec {
        id: "us_nasdaq_composite",
        kind: HeatmapType::Stocks,
        label: "Nasdaq Composite",
        section: "United States",
        currency: "USD",
        default_limit: 1000,
    },
    DatasetSpec {
        id: "us_nyse",
        kind: HeatmapType::Stocks,
        label: "NYSE",
        section: "United States",
        currency: "USD",
        default_limit: 1000,
    },
    DatasetSpec {
        id: "us_all",
        kind: HeatmapType::Stocks,
        label: "All US stocks",
        section: "United States",
        currency: "USD",
        default_limit: 1000,
    },
    DatasetSpec {
        id: "tw_twse",
        kind: HeatmapType::Stocks,
        label: "TWSE listed",
        section: "Taiwan",
        currency: "TWD",
        default_limit: 1000,
    },
    DatasetSpec {
        id: "tw_tpex",
        kind: HeatmapType::Stocks,
        label: "TPEx listed",
        section: "Taiwan",
        currency: "TWD",
        default_limit: 900,
    },
    DatasetSpec {
        id: NIFTY_500_DATASET,
        kind: HeatmapType::Stocks,
        label: "NIFTY 500",
        section: "India",
        currency: "INR",
        default_limit: 500,
    },
    DatasetSpec {
        id: "us_etfs",
        kind: HeatmapType::Etfs,
        label: "US ETFs",
        section: "United States",
        currency: "USD",
        default_limit: 500,
    },
    DatasetSpec {
        id: "tw_etfs",
        kind: HeatmapType::Etfs,
        label: "Taiwan ETFs",
        section: "Taiwan",
        currency: "TWD",
        default_limit: 400,
    },
    DatasetSpec {
        id: "crypto_all",
        kind: HeatmapType::Crypto,
        label: "All coins",
        section: "Crypto",
        currency: "USD",
        default_limit: 250,
    },
    DatasetSpec {
        id: "crypto_ex_btc",
        kind: HeatmapType::Crypto,
        label: "Excluding Bitcoin",
        section: "Crypto",
        currency: "USD",
        default_limit: 250,
    },
    DatasetSpec {
        id: "crypto_ex_stable",
        kind: HeatmapType::Crypto,
        label: "Excluding stablecoins",
        section: "Crypto",
        currency: "USD",
        default_limit: 250,
    },
    DatasetSpec {
        id: "crypto_defi",
        kind: HeatmapType::Crypto,
        label: "DeFi",
        section: "Crypto",
        currency: "USD",
        default_limit: 250,
    },
    DatasetSpec {
        id: BINANCE_SPOT_DATASET,
        kind: HeatmapType::Crypto,
        label: "Binance USDT Top 150",
        section: "Crypto",
        currency: "USDT",
        default_limit: 150,
    },
];

/// Preferred data set per family (the first available one is served), as
/// the Python `DEFAULTS`.
pub fn default_dataset(kind: HeatmapType) -> &'static str {
    match kind {
        HeatmapType::Stocks => "us_sp500",
        HeatmapType::Etfs => "us_etfs",
        HeatmapType::Crypto => "crypto_all",
    }
}

/// Default size metric per family (ETF AUM is unavailable), as the Python
/// `DEFAULT_SIZE`.
pub fn default_size(kind: HeatmapType) -> &'static str {
    match kind {
        HeatmapType::Stocks => "market_cap",
        HeatmapType::Etfs => "turnover_1d",
        HeatmapType::Crypto => "market_cap",
    }
}

/// Default grouping per family, as the Python `DEFAULT_GROUPING`.
pub const fn default_grouping(kind: HeatmapType) -> GroupingId {
    match kind {
        HeatmapType::Stocks => GroupingId::Sector,
        HeatmapType::Etfs => GroupingId::AssetClass,
        HeatmapType::Crypto => GroupingId::None,
    }
}

/// Finds a data set definition (Python's `dataset`).
pub fn dataset(dataset_id: &str) -> Option<&'static DatasetSpec> {
    DATASETS.iter().find(|row| row.id == dataset_id)
}

/// Returns the size options of a family (Python's `sizes`).
pub fn sizes(kind: HeatmapType) -> &'static [MetricSpec] {
    match kind {
        HeatmapType::Stocks => &STOCK_SIZES,
        HeatmapType::Etfs => &ETF_SIZES,
        HeatmapType::Crypto => &CRYPTO_SIZES,
    }
}

/// Returns the colour options of a family (Python's `colors`).
pub fn colors(kind: HeatmapType) -> &'static [MetricSpec] {
    if kind == HeatmapType::Crypto {
        &CRYPTO_COLORS
    } else {
        &STOCK_COLORS
    }
}

/// Builds metric options with their availability (Python's `metric_rows`).
pub fn metric_rows(
    specs: &'static [MetricSpec],
    unavailable: &std::collections::BTreeMap<String, String>,
) -> Vec<HeatmapMetric> {
    specs
        .iter()
        .map(|spec| HeatmapMetric {
            id: spec.id.to_owned(),
            label: spec.label.to_owned(),
            format: spec.format,
            scale: spec.scale,
            available: !unavailable.contains_key(spec.id),
            reason: unavailable.get(spec.id).cloned(),
        })
        .collect()
}

/// Builds grouping options of a family; crypto maps are always flat
/// (Python's `groupings`).
pub fn groupings(
    kind: HeatmapType,
    unavailable: &std::collections::BTreeMap<String, String>,
) -> Vec<HeatmapGrouping> {
    let mut options: Vec<(GroupingId, &'static str)> = vec![(GroupingId::None, "No group")];
    if kind == HeatmapType::Stocks {
        options.insert(0, (GroupingId::Sector, "Sector"));
    }
    if kind == HeatmapType::Etfs {
        options.insert(0, (GroupingId::AssetClass, "Asset class"));
    }
    options
        .into_iter()
        .map(|(id, label)| HeatmapGrouping {
            id,
            label: label.to_owned(),
            available: !unavailable.contains_key(grouping_key(id)),
            reason: unavailable.get(grouping_key(id)).cloned(),
        })
        .collect()
}

/// Returns the map key of a grouping id.
pub fn grouping_key(id: GroupingId) -> &'static str {
    match id {
        GroupingId::Sector => "sector",
        GroupingId::AssetClass => "asset_class",
        GroupingId::None => "none",
    }
}
