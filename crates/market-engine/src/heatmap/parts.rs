// SPDX-License-Identifier: MIT
//! Building blocks shared by the stock, ETF and crypto heatmap builders,
//! ported from the Python `market_data/app/heatmap_parts.py`.

use super::{
    cache::{HeatmapError, SourceCache},
    models::{HeatmapProvenance, HeatmapTile},
};
use futures_util::future::BoxFuture;
use joseph_contracts::Venue;
use joseph_market_core::Clock;
use rust_decimal::Decimal;
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::api::instruments::{InstrumentDirectory, Listing};

/// How long the instrument index used to open charts is reused (Python's
/// `INSTRUMENTS_TTL_MS`).
pub const INSTRUMENTS_TTL_MS: u64 = 10 * 60_000;

/// Reads one configured market overview source (Python's `OverviewPort`).
pub trait OverviewPort: Send + Sync {
    /// The provider's board type.
    type Board: Clone + Send + Sync + 'static;

    /// Fetches the current provider snapshot; an error means the upstream
    /// cannot serve the board (Python's `JosephError`).
    fn snapshot(&self) -> BoxFuture<'_, Result<Self::Board, HeatmapError>>;

    /// Releases the provider resources (Python's `OverviewPort.close`).
    fn close(&self) -> BoxFuture<'_, ()>;
}

/// A deadline shared by the source loads of one request (Python's
/// `Budget`).
#[derive(Clone, Debug)]
pub struct Budget {
    deadline: Instant,
}

impl Budget {
    /// Starts the budget now, allowing `seconds` of waiting in total.
    pub fn new(seconds: f64) -> Self {
        Self {
            deadline: Instant::now() + Duration::from_secs_f64(seconds.max(0.0)),
        }
    }

    /// Returns the remaining time (never negative), as the Python `left`.
    pub fn left(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

/// What a builder contributes to a snapshot (Python's `Part`).
#[derive(Default)]
pub struct Part {
    /// Tiles, unordered.
    pub tiles: Vec<HeatmapTile>,
    /// Members before the limit.
    pub universe_count: i64,
    /// Sources used.
    pub provenance: Vec<HeatmapProvenance>,
    /// Failures by source label.
    pub source_errors: BTreeMap<String, String>,
    /// Whether a source is still loading.
    pub pending: bool,
    /// Why a metric or grouping is unavailable, by id; ids without a
    /// reason are available when at least one tile has them.
    pub reasons: BTreeMap<String, String>,
    /// Optional data-dependent default size metric.
    pub default_size: Option<String>,
}

impl Part {
    /// Creates an empty part.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a cache's failure and loading state (Python's
    /// `note_cache`).
    pub fn note_cache<T: Clone + Send + Sync + 'static>(
        &mut self,
        label: &str,
        cache: &SourceCache<T>,
    ) {
        if let Some(error) = cache.error() {
            self.source_errors.insert(label.to_owned(), error);
        }
        if cache.pending() && !cache.has_value() {
            self.pending = true;
        }
    }

    /// Appends one provenance row.
    pub fn note(
        &mut self,
        field: impl Into<String>,
        source: impl Into<String>,
        as_of_ms: Option<u64>,
        note: Option<&str>,
    ) {
        self.provenance.push(HeatmapProvenance {
            field: field.into(),
            source: source.into(),
            as_of_ms: as_of_ms.map(|value| value as i64),
            note: note.map(str::to_owned),
        });
    }
}

/// Formats metric values, dropping missing ones (Python's `texts`).
pub fn texts(values: &BTreeMap<String, Option<Decimal>>) -> BTreeMap<String, String> {
    values
        .iter()
        .filter_map(|(key, value)| value.map(|value| (key.clone(), super::metrics::to_text(value))))
        .collect()
}

/// Keeps the provider metrics whose ids the board displays, so a provider
/// key never replaces another metric (Python's `select`).
pub fn select(values: &BTreeMap<String, Decimal>, keys: &[&str]) -> BTreeMap<String, Decimal> {
    values
        .iter()
        .filter(|(key, _)| keys.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), *value))
        .collect()
}

/// Keeps the already-formatted provider returns whose ids the board
/// displays; the Rust overview boards publish decimal strings.
pub fn select_text(values: &BTreeMap<&str, String>, keys: &[&str]) -> BTreeMap<String, String> {
    values
        .iter()
        .filter(|(key, _)| keys.contains(key))
        .map(|(key, value)| ((*key).to_owned(), value.clone()))
        .collect()
}

/// Chooses equal weighting or the smallest known capitalization (Python's
/// `capitalization_floor`): equal weighting when fewer than half of the
/// members have caps; the second element is then the minimum known display
/// weight in market-cap mode.
pub fn capitalization_floor(caps: &[Option<Decimal>]) -> (bool, Option<Decimal>) {
    let known: Vec<Decimal> = caps.iter().filter_map(|cap| *cap).collect();
    let equal = known.is_empty() || known.len() * 2 < caps.len();
    (equal, if equal { None } else { known.into_iter().min() })
}

/// Reads a tile's size metric for ordering (Python's `size_value`): the
/// value, or -1 when missing (sorted last).
pub fn size_value(tile: &HeatmapTile, metric: &str) -> Decimal {
    tile.metrics
        .get(metric)
        .and_then(|text| text.parse().ok())
        .unwrap_or_else(|| Decimal::new(-1, 0))
}

/// Orders tiles largest first by a size metric, then by symbol (Python's
/// `rank`); the order is stable like Python's `sorted`.
pub fn rank(tiles: Vec<HeatmapTile>, metric: &str) -> Vec<HeatmapTile> {
    let mut tiles = tiles;
    tiles.sort_by(|left, right| {
        size_value(right, metric)
            .cmp(&size_value(left, metric))
            .then_with(|| left.symbol.cmp(&right.symbol))
    });
    tiles
}

/// Cached lookup of enabled instruments for opening charts (Python's
/// `InstrumentIndex`).
pub struct InstrumentIndex {
    directory: Arc<dyn InstrumentDirectory>,
    venues: Vec<Venue>,
    cache: SourceCache<Vec<Listing>>,
}

impl InstrumentIndex {
    /// Creates an empty index over the directory's venues.
    pub fn new(
        directory: Arc<dyn InstrumentDirectory>,
        venues: Vec<Venue>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            directory,
            venues,
            cache: SourceCache::new("instrument registry", clock, INSTRUMENTS_TTL_MS),
        }
    }

    /// Tells whether a venue is enabled (Python's `has_venue`).
    pub fn has_venue(&self, venue: Venue) -> bool {
        self.venues.contains(&venue)
    }

    /// Returns the enabled venues in index order.
    pub fn venues(&self) -> &[Venue] {
        &self.venues
    }

    /// Lists enabled instruments of some venues (Python's `rows`): the
    /// instruments of those venues, or None while the registry loads.
    pub async fn rows(&self, budget: Duration, venues: &[Venue]) -> Option<Vec<Listing>> {
        if !venues.iter().any(|venue| self.has_venue(*venue)) {
            return Some(Vec::new());
        }
        let directory = self.directory.clone();
        let load: super::cache::LoadFn<Vec<Listing>> = Arc::new(move || {
            let directory = directory.clone();
            Box::pin(async move {
                directory
                    .listings(None)
                    .await
                    .map_err(|err| HeatmapError(err.to_string()))
            })
        });
        let rows = self.cache.get(load, budget, None).await?;
        Some(
            rows.into_iter()
                .filter(|row| venues.contains(&row.instrument.venue()))
                .collect(),
        )
    }

    /// Cancels a running registry load (Python's `close`).
    pub async fn close(&self) {
        self.cache.close().await;
    }
}
