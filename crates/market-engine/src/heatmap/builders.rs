// SPDX-License-Identifier: MIT
//! The heatmap data-set builders: the entitled Binance spot board, the
//! tenant-entitled NIFTY 500 board, the keyless CoinGecko crypto coins and
//! the S&P 500 over the licensed constituent file and the keyless Yahoo
//! board. Ported from the Python `market_data/app/heatmap_binance.py`,
//! `heatmap_nifty.py`, `heatmap_crypto.py` and the S&P 500 paths of
//! `heatmap_us.py`.
//!
//! The Rust overview boards of `joseph-market-feeds` publish their returns
//! and spark closes as already-formatted decimal strings, so the builders
//! pass those through instead of re-formatting them.

use super::{
    cache::{HeatmapError, SourceCache},
    catalog,
    coins::{Coin, CoinSource, DEFI, STABLECOINS},
    licensed::{MemberRow, Sp500Members},
    metrics::{self, to_text},
    models::{HeatmapProvenance, HeatmapTile},
    parts::{self, Budget, InstrumentIndex, OverviewPort, Part},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::Clock;
use joseph_market_feeds::overview::SpotBoard;
use joseph_market_feeds::upstox::NiftyBoard;
use joseph_market_feeds::yahoo::overview::Sp500Board;
use rust_decimal::Decimal;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

/// The provider return ids the Binance board displays (Python's
/// `_RETURN_IDS`): others could shadow the size metric.
const BINANCE_RETURN_IDS: [&str; 7] = [
    "change_1d",
    "perf_1w",
    "perf_1m",
    "perf_3m",
    "perf_6m",
    "perf_ytd",
    "perf_1y",
];
/// The provider return ids the NIFTY board displays (Python's
/// `_RETURN_IDS`): the stock colour options.
const NIFTY_RETURN_IDS: [&str; 14] = [
    "change_1d",
    "change_1h",
    "change_4h",
    "perf_1w",
    "perf_1m",
    "perf_3m",
    "perf_6m",
    "perf_ytd",
    "perf_1y",
    "premarket_change",
    "postmarket_change",
    "relative_volume",
    "volatility_1d",
    "gap",
];
/// The NIFTY board's chart refusal without Yahoo (Python's `_NO_CHART`).
const NIFTY_NO_CHART: &str = "No NSE chart for this listing";
/// The NIFTY board's chart refusal with the delayed Yahoo source (Python's
/// `_YAHOO_CHART`).
const NIFTY_YAHOO_CHART: &str =
    "NSE charts are served by the Rust Market service (Yahoo, delayed), not by this Market service";
/// Pages of 250 coins read for the market-wide data sets (Python's
/// `TOP_PAGES`).
const TOP_PAGES: u32 = 2;
/// The crypto chart quote assets, in preference order (Python's `_QUOTES`).
const QUOTES: [&str; 3] = ["USDT", "USD", "USDC"];
/// The crypto venues searched for a chart (Python's `CRYPTO_VENUES`):
/// every venue that is no securities exchange, rate publisher, DEMO or
/// synthetic venue.
pub const CRYPTO_VENUES: [Venue; 9] = [
    Venue::Bybit,
    Venue::Okx,
    Venue::Coinbase,
    Venue::Kraken,
    Venue::Binance,
    Venue::Hyperliquid,
    Venue::Lighter,
    Venue::Bitget,
    Venue::Mexc,
];
/// The chart refusal of a coin no configured venue lists (Python's
/// `NO_CHART`).
pub const NO_CHART: &str = "No chart on configured venues";
/// The refusal of a crypto window CoinGecko does not publish (Python's
/// `NO_WINDOW`).
pub const NO_WINDOW: &str = "CoinGecko markets do not publish this window";
/// The US chart refusal of the S&P 500 builder (Python's `NO_CHART`).
const US_NO_CHART: &str = "No chart on configured venues: US charts need Alpaca keys (JOSEPH_ALPACA_KEY_ID, JOSEPH_ALPACA_SECRET_KEY)";
/// The ETF refusal of the US builder (Python's `unavailable`).
pub const US_ETF_REASON: &str = "US ETF quotes need Alpaca keys (JOSEPH_ALPACA_KEY_ID, JOSEPH_ALPACA_SECRET_KEY); no keyless source lists ETF quotes";
/// The refusal of every data set whose public source is unconfigured
/// (Python's `unavailable` messages).
pub const DISABLED: &str = "public heatmap sources are disabled (DEMO-only engine)";
/// The S&P 500 builder's intraday refusal (Python's `INTRADAY`).
const INTRADAY: &str = "intraday changes are not loaded for heatmaps (daily data only)";
/// The S&P 500 Yahoo chart refusal (Python's `YAHOO_CHART`).
const YAHOO_CHART: &str = "US charts on this Market service need Alpaca keys; with Yahoo enabled the Rust Market service serves delayed charts";
/// The Yahoo provenance label (Python's `YAHOO_PRICES`).
const YAHOO_PRICES: &str = "Yahoo Finance (delayed)";
/// The Yahoo provenance note (Python's `YAHOO_NOTE`).
const YAHOO_NOTE: &str = "Delayed, not real time; Yahoo's terms allow personal, non-commercial use only. Market cap is Yahoo's shares times the delayed price.";
/// The Yahoo refusal of a missing metric (Python's `YAHOO_MISSING`).
const YAHOO_MISSING: &str = "not in the Yahoo board (daily closes only)";
/// The Yahoo board return ids the S&P 500 tiles display (Python's
/// `_YAHOO_RETURNS`).
const YAHOO_RETURNS: [&str; 7] = [
    "change_1d",
    "perf_1w",
    "perf_1m",
    "perf_3m",
    "perf_6m",
    "perf_ytd",
    "perf_1y",
];
/// The metrics the Yahoo board never supplies (Python's
/// `_YAHOO_MISSING_METRICS`).
const YAHOO_MISSING_METRICS: [&str; 11] = [
    "relative_volume",
    "volume_1d",
    "volume_1w",
    "volume_1m",
    "turnover_1d",
    "turnover_1w",
    "turnover_1m",
    "premarket_change",
    "postmarket_change",
    "gap",
    "volatility_1d",
];
/// The metrics the daily-bar builder never supplies (Python's
/// `_BAR_METRICS`).
const BAR_METRICS: [&str; 11] = [
    "perf_1w",
    "perf_1m",
    "perf_3m",
    "perf_6m",
    "perf_ytd",
    "perf_1y",
    "relative_volume",
    "volume_1w",
    "volume_1m",
    "turnover_1w",
    "turnover_1m",
];

/// Wraps a callback so the cache can start one refresh (the Python loader
/// callable).
fn load_fn<T>(
    load: impl Fn() -> BoxFuture<'static, Result<T, HeatmapError>> + Send + Sync + 'static,
) -> super::cache::LoadFn<T> {
    Arc::new(load)
}

/// Waits the request budget left, so a load is never awaited past it.
fn remaining(budget: &Budget) -> Duration {
    budget.left()
}

/// The entitled Binance USDT spot overview board (Python's
/// `BinanceSpotBoard`): exposes a cached board to authorized callers.
pub struct BinanceSpotBoard {
    provider: Arc<dyn OverviewPort<Board = SpotBoard>>,
    index: Arc<InstrumentIndex>,
    cache: SourceCache<SpotBoard>,
}

impl BinanceSpotBoard {
    /// Creates the board cache over the given provider.
    pub fn new(
        provider: Arc<dyn OverviewPort<Board = SpotBoard>>,
        index: Arc<InstrumentIndex>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            provider,
            index,
            cache: SourceCache::with_backoff("Binance spot board", clock, 30_000, 30_000),
        }
    }

    /// Builds the Binance board from a fresh or last known snapshot: tiles
    /// with provider provenance and per-symbol errors, or a pending
    /// response while the first load finishes.
    pub async fn build(&self, limit: i64, budget: &Budget) -> Part {
        let mut part = Part::new();
        let provider = self.provider.clone();
        let board = self
            .cache
            .get(
                load_fn(move || {
                    let provider = provider.clone();
                    Box::pin(async move { provider.snapshot().await })
                }),
                remaining(budget),
                None,
            )
            .await;
        part.note_cache(self.cache.name(), &self.cache);
        let Some(board) = board else {
            return part;
        };
        let rows = self
            .index
            .rows(remaining(budget), &[Venue::Binance])
            .await
            .unwrap_or_default();
        let chart_ids: BTreeMap<String, String> = rows
            .iter()
            .filter(|row| {
                row.instrument.market_type() == MarketType::Spot
                    && row.status == "TRADING"
                    && row.quote == "USDT"
            })
            .map(|row| {
                (
                    row.instrument.venue_market_id().to_owned(),
                    row.instrument.to_string(),
                )
            })
            .collect();
        part.tiles = board
            .rows
            .iter()
            .take(limit.max(0) as usize)
            .map(|row| {
                let mut values = parts::select_text(&row.returns, &BINANCE_RETURN_IDS);
                values.insert(
                    catalog::BINANCE_SPOT_SIZE.to_owned(),
                    to_text(row.quote_volume_24h),
                );
                HeatmapTile {
                    key: row.symbol.clone(),
                    symbol: row.base_asset.clone(),
                    name: None,
                    group: None,
                    industry: None,
                    exchange: Some("Binance".to_owned()),
                    instrument_id: chart_ids.get(&row.symbol).cloned(),
                    chart_unavailable_reason: (!chart_ids.contains_key(&row.symbol))
                        .then(|| "Binance spot chart is unavailable for this pair".to_owned()),
                    price: Some(to_text(row.price)),
                    spark: Some(row.spark.clone()),
                    layout_weight: None,
                    metrics: values,
                    as_of_ms: Some(row.as_of_ms as i64),
                    error: row.history_error.map(str::to_owned),
                }
            })
            .collect();
        part.universe_count = board.universe_count as i64;
        part.provenance.push(HeatmapProvenance {
            field: "Membership, turnover and spot returns".to_owned(),
            source: "Binance spot".to_owned(),
            as_of_ms: Some(board.as_of_ms as i64),
            note: Some("Rolling 24h USDT turnover. 1D uses the UTC open.".to_owned()),
        });
        part
    }

    /// Cancels cached work before closing the provider.
    pub async fn close(&self) {
        self.cache.close().await;
        self.provider.close().await;
    }
}

/// The tenant-entitled NIFTY 500 board (Python's `Nifty500Board`):
/// assembles a stock overview with explicit capitalization coverage.
pub struct Nifty500Board {
    provider: Arc<dyn OverviewPort<Board = NiftyBoard>>,
    cache: SourceCache<NiftyBoard>,
}

impl Nifty500Board {
    /// Starts with an empty board and owns its source cache.
    pub fn new(provider: Arc<dyn OverviewPort<Board = NiftyBoard>>, clock: Arc<dyn Clock>) -> Self {
        Self {
            provider,
            cache: SourceCache::with_backoff("NIFTY 500 board", clock, 30_000, 30_000),
        }
    }

    /// Builds available tiles from the freshest known entitled board: a
    /// ranked tile collection, sizing policy and upstream provenance.
    pub async fn build(&self, limit: i64, budget: &Budget) -> Part {
        let mut part = Part::new();
        let provider = self.provider.clone();
        let board = self
            .cache
            .get(
                load_fn(move || {
                    let provider = provider.clone();
                    Box::pin(async move { provider.snapshot().await })
                }),
                remaining(budget),
                None,
            )
            .await;
        part.note_cache(self.cache.name(), &self.cache);
        let Some(board) = board else {
            return part;
        };
        let caps: Vec<Option<Decimal>> = board.rows.iter().map(|row| row.market_cap).collect();
        let (equal, floor) = parts::capitalization_floor(&caps);
        part.default_size = Some(if equal { catalog::MONO } else { "market_cap" }.to_owned());
        let yahoo = board.source == "yahoo";
        let sizing = if equal {
            "Equal weighted because most caps are unavailable"
        } else {
            "Market cap, with minimum known weight if missing"
        };
        let tiles: Vec<HeatmapTile> = board
            .rows
            .iter()
            .map(|row| {
                let mut values = parts::select_text(&row.returns, &NIFTY_RETURN_IDS);
                if let Some(cap) = row.market_cap {
                    values.insert("market_cap".to_owned(), to_text(cap));
                }
                HeatmapTile {
                    key: row.symbol.clone(),
                    symbol: row.symbol.clone(),
                    name: Some(row.name.clone()),
                    group: if row.industry.is_empty() {
                        None
                    } else {
                        Some(row.industry.clone())
                    },
                    industry: None,
                    exchange: Some("NSE".to_owned()),
                    instrument_id: None,
                    chart_unavailable_reason: Some(
                        if yahoo {
                            NIFTY_YAHOO_CHART
                        } else {
                            NIFTY_NO_CHART
                        }
                        .to_owned(),
                    ),
                    price: row.price.map(to_text),
                    spark: Some(row.spark.clone()),
                    layout_weight: match (floor, row.market_cap) {
                        (Some(floor), None) => Some(to_text(floor)),
                        _ => None,
                    },
                    metrics: values,
                    as_of_ms: row.as_of_ms.map(|value| value as i64),
                    error: row.source_error.map(str::to_owned),
                }
            })
            .collect();
        let metric = part
            .default_size
            .clone()
            .unwrap_or_else(|| catalog::MONO.to_owned());
        let mut ranked = parts::rank(tiles, &metric);
        ranked.truncate(limit.max(0) as usize);
        part.tiles = ranked;
        part.universe_count = board.universe_count as i64;
        part.pending = board.pending && self.cache.error().is_none();
        part.provenance.push(HeatmapProvenance {
            field: "Membership and industry".to_owned(),
            source: board.membership.clone(),
            as_of_ms: Some(board.as_of_ms as i64),
            note: None,
        });
        part.provenance.push(HeatmapProvenance {
            field: "Prices and performance".to_owned(),
            source: if yahoo {
                YAHOO_PRICES
            } else {
                "Upstox NSE data"
            }
            .to_owned(),
            as_of_ms: Some(board.as_of_ms as i64),
            note: Some(if yahoo {
                format!("Delayed, not real time; personal use only. {sizing}")
            } else {
                sizing.to_owned()
            }),
        });
        part
    }

    /// Cancels a pending refresh and releases the board's source.
    pub async fn close(&self) {
        self.cache.close().await;
        self.provider.close().await;
    }
}

/// Maps a coin row to heatmap metrics (Python's `coin_metrics`): sizes,
/// changes and the 24-hour volatility (high over low).
pub fn coin_metrics(coin: &Coin) -> BTreeMap<String, Option<Decimal>> {
    let mut values: BTreeMap<String, Option<Decimal>> = BTreeMap::new();
    values.insert("market_cap".to_owned(), coin.market_cap);
    values.insert("fd_market_cap".to_owned(), coin.fd_market_cap);
    values.insert("volume_usd_24h".to_owned(), coin.volume);
    for (metric, window) in [
        ("change_1h", "1h"),
        ("change_1d", "24h"),
        ("perf_1w", "7d"),
        ("perf_1m", "30d"),
        ("perf_1y", "1y"),
    ] {
        values.insert(
            metric.to_owned(),
            coin.changes
                .get(window)
                .copied()
                .map(|change| metrics::quantize(change, 4)),
        );
    }
    if let (Some(high), Some(low)) = (coin.high_24h, coin.low_24h)
        && high >= low
    {
        values.insert(
            "volatility_1d".to_owned(),
            metrics::pct(Some(high), Some(low)),
        );
    }
    values
}

/// Chooses one chartable instrument per base asset (Python's
/// `chart_index`): the Binance USDⓈ-M perpetual of an enabled venue first,
/// else a spot USDT, USD or USDC pair, by venue preference then quote.
pub fn chart_index(
    rows: &[crate::api::instruments::Listing],
    venues: &[Venue],
) -> BTreeMap<String, crate::api::instruments::Listing> {
    let rank = |row: &crate::api::instruments::Listing| -> (u8, usize, usize) {
        let perp = row.instrument.venue() == Venue::Binance
            && row.instrument.market_type() == MarketType::Perp
            && row.quote == "USDT";
        (
            if perp { 0 } else { 1 },
            venues
                .iter()
                .position(|venue| *venue == row.instrument.venue())
                .unwrap_or(99),
            QUOTES
                .iter()
                .position(|quote| *quote == row.quote)
                .unwrap_or(QUOTES.len()),
        )
    };
    let mut candidates: Vec<&crate::api::instruments::Listing> = rows
        .iter()
        .filter(|row| {
            QUOTES.contains(&row.quote.as_str())
                && (row.instrument.market_type() == MarketType::Spot
                    || (row.instrument.venue() == Venue::Binance
                        && row.instrument.market_type() == MarketType::Perp))
                && row.status == "TRADING"
        })
        .collect();
    candidates.sort_by_key(|row| rank(row));
    let mut out: BTreeMap<String, crate::api::instruments::Listing> = BTreeMap::new();
    for row in candidates {
        out.entry(row.canonical_base.to_uppercase())
            .or_insert_with(|| row.clone());
    }
    out
}

/// Builds the crypto data sets from keyless CoinGecko markets (Python's
/// `CryptoCoins`). The top coins are cached for a minute, the stablecoin
/// list for an hour; a tile opens the coin's chart on an enabled venue.
pub struct CryptoCoins {
    source: Option<Arc<dyn CoinSource>>,
    index: Arc<InstrumentIndex>,
    top: SourceCache<Vec<Coin>>,
    stable: SourceCache<Vec<Coin>>,
    defi: SourceCache<Vec<Coin>>,
}

impl CryptoCoins {
    /// Creates empty caches.
    pub fn new(
        source: Option<Arc<dyn CoinSource>>,
        index: Arc<InstrumentIndex>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            source,
            index,
            top: SourceCache::new("coingecko markets", clock.clone(), 60_000),
            stable: SourceCache::new("coingecko stablecoins", clock.clone(), 3_600_000),
            defi: SourceCache::new("coingecko defi", clock, 60_000),
        }
    }

    /// Explains why a crypto data set cannot be served (Python's
    /// `unavailable`): the disabled message without a source.
    pub fn unavailable(&self) -> Option<String> {
        self.source.is_none().then(|| DISABLED.to_owned())
    }

    /// Loads the coins of a data set, largest first (Python's `_coins`).
    async fn load(&self, dataset_id: &str, budget: &Budget, part: &mut Part) -> Vec<Coin> {
        let Some(source) = self.source.clone() else {
            return Vec::new();
        };
        if dataset_id == "crypto_defi" {
            let defi = source.clone();
            let coins = self
                .defi
                .get(
                    load_fn(move || {
                        let defi = defi.clone();
                        Box::pin(async move { defi.markets(Some(DEFI), 1).await })
                    }),
                    remaining(budget),
                    None,
                )
                .await;
            part.note_cache(self.defi.name(), &self.defi);
            return coins.unwrap_or_default();
        }
        let top = source.clone();
        let coins = self
            .top
            .get(
                load_fn(move || {
                    let top = top.clone();
                    Box::pin(async move { top.markets(None, TOP_PAGES).await })
                }),
                remaining(budget),
                None,
            )
            .await;
        part.note_cache(self.top.name(), &self.top);
        let mut rows = coins.unwrap_or_default();
        if dataset_id == "crypto_ex_btc" {
            rows.retain(|coin| coin.id != "bitcoin");
        }
        if dataset_id == "crypto_ex_stable" {
            let stable = source.clone();
            let list = self
                .stable
                .get(
                    load_fn(move || {
                        let stable = stable.clone();
                        Box::pin(async move { stable.markets(Some(STABLECOINS), 1).await })
                    }),
                    remaining(budget),
                    None,
                )
                .await;
            part.note_cache(self.stable.name(), &self.stable);
            let Some(list) = list else {
                // Without the list, stablecoins could not be excluded.
                return Vec::new();
            };
            let ids: std::collections::BTreeSet<String> =
                list.into_iter().map(|coin| coin.id).collect();
            rows.retain(|coin| !ids.contains(&coin.id));
        }
        rows
    }

    /// Builds a crypto data set: tiles of a flat map (Python's `coins`).
    pub async fn coins(&self, dataset_id: &str, limit: i64, budget: &Budget) -> Part {
        let mut part = Part::new();
        let coins = self.load(dataset_id, budget, &mut part).await;
        part.universe_count = coins.len() as i64;
        let rows = self.index.rows(remaining(budget), &CRYPTO_VENUES).await;
        if rows.is_none() {
            part.pending = true;
        }
        let charts = chart_index(&rows.unwrap_or_default(), self.index.venues());
        let tiles: Vec<HeatmapTile> = coins
            .iter()
            .map(|coin| {
                let listing = charts.get(&coin.symbol);
                HeatmapTile {
                    key: coin.id.clone(),
                    symbol: coin.symbol.clone(),
                    name: Some(coin.name.clone()),
                    group: None,
                    industry: None,
                    exchange: None,
                    instrument_id: listing.map(|row| row.instrument.to_string()),
                    chart_unavailable_reason: listing.is_none().then(|| NO_CHART.to_owned()),
                    price: coin.price.map(to_text),
                    spark: None,
                    layout_weight: None,
                    metrics: parts::texts(&coin_metrics(coin)),
                    as_of_ms: coin.as_of_ms.map(|value| value as i64),
                    error: None,
                }
            })
            .collect();
        let mut ranked = parts::rank(tiles, "market_cap");
        ranked.truncate(limit.max(0) as usize);
        part.tiles = ranked;
        for metric in ["change_4h", "perf_3m", "perf_6m", "perf_ytd"] {
            part.reasons.insert(metric.to_owned(), NO_WINDOW.to_owned());
        }
        part.provenance.push(HeatmapProvenance {
            field: "Coins, market cap, volume & changes".to_owned(),
            source: "CoinGecko coins/markets (keyless, USD)".to_owned(),
            as_of_ms: if dataset_id == "crypto_defi" {
                self.defi.loaded_ms()
            } else {
                self.top.loaded_ms()
            }
            .map(|value| value as i64),
            note: Some("Cached 60 s; volatility 24h = (high - low) / low".to_owned()),
        });
        if dataset_id == "crypto_ex_stable" {
            part.provenance.push(HeatmapProvenance {
                field: "Stablecoin exclusion".to_owned(),
                source: "CoinGecko category: stablecoins".to_owned(),
                as_of_ms: self.stable.loaded_ms().map(|value| value as i64),
                note: None,
            });
        }
        part
    }

    /// Cancels background loads and closes the coin source.
    pub async fn close(&self) {
        for cache in [&self.top, &self.stable, &self.defi] {
            cache.close().await;
        }
        if let Some(source) = &self.source {
            source.close().await;
        }
    }
}

/// The S&P 500 builder (the `us_sp500` paths of the Python `UsEquities`):
/// the licensed constituent file's members, sectors and caps, with the
/// keyless Yahoo board supplying prices and the missing caps. The Nasdaq
/// screener source has no Rust adapter, so a data set without the licensed
/// file or the Yahoo board is reported disabled by the service.
///
/// A member tuple carries symbol, name, sector, industry and the listing
/// exchange, which the licensed file or the Yahoo board supplies.
type Sp500MemberTuple = (String, String, String, Option<String>, Option<String>);

pub struct Sp500 {
    sp500: Option<Arc<dyn Sp500Members>>,
    yahoo: Option<Arc<dyn OverviewPort<Board = Sp500Board>>>,
    sp500_cache: SourceCache<Vec<MemberRow>>,
    yahoo_cache: SourceCache<Sp500Board>,
}

impl Sp500 {
    /// Creates empty caches over the configured licensed and Yahoo sources.
    pub fn new(
        sp500: Option<Arc<dyn Sp500Members>>,
        yahoo: Option<Arc<dyn OverviewPort<Board = Sp500Board>>>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            sp500,
            yahoo,
            sp500_cache: SourceCache::with_backoff(
                "licensed S&P 500 membership",
                clock.clone(),
                180_000,
                30_000,
            ),
            yahoo_cache: SourceCache::with_backoff("Yahoo S&P 500 board", clock, 30_000, 30_000),
        }
    }

    /// Tells whether a configured source can serve the S&P 500 (Python's
    /// `unavailable` for `us_sp500`).
    pub fn configured(&self) -> bool {
        self.sp500.is_some() || self.yahoo.is_some()
    }

    /// Loads the licensed membership rows and records their provenance
    /// (Python's `_stock_rows`). The screener source has no Rust port, so
    /// only the licensed branch exists here.
    async fn stock_rows(&self, budget: &Budget, part: &mut Part) -> Vec<MemberRow> {
        let Some(source) = self.sp500.clone() else {
            return Vec::new();
        };
        let rows = self
            .sp500_cache
            .get(
                load_fn(move || {
                    let source = source.clone();
                    Box::pin(async move { source.members().await })
                }),
                remaining(budget),
                None,
            )
            .await;
        part.note_cache(self.sp500_cache.name(), &self.sp500_cache);
        part.provenance.push(HeatmapProvenance {
            field: "Membership, sector, industry and market cap".to_owned(),
            source: "Licensed S&P 500 constituent file".to_owned(),
            as_of_ms: self.sp500_cache.loaded_ms().map(|value| value as i64),
            note: None,
        });
        rows.unwrap_or_default()
    }

    /// Reads the screener's own delayed values (Python's
    /// `_fallback_metrics`): market cap, change, volume and an estimated
    /// turnover. The licensed file carries no quote fields, so only the
    /// capitalization survives.
    fn fallback_metrics(row: &MemberRow) -> BTreeMap<String, Option<Decimal>> {
        let turnover = match (row.last, row.volume) {
            (Some(last), Some(volume)) => Some(last * volume),
            _ => None,
        };
        let mut values: BTreeMap<String, Option<Decimal>> = BTreeMap::new();
        values.insert(
            "market_cap".to_owned(),
            row.market_cap.map(|cap| metrics::quantize(cap, 0)),
        );
        values.insert("change_1d".to_owned(), row.change_pct);
        values.insert("volume_1d".to_owned(), row.volume);
        values.insert("turnover_1d".to_owned(), turnover);
        values
    }

    /// Builds the S&P 500 data set (Python's `stocks`): the Yahoo board
    /// when configured, else the licensed file's members.
    pub async fn stocks(&self, limit: i64, budget: &Budget) -> Part {
        if self.yahoo.is_some() {
            return self.yahoo_stocks(limit, budget).await;
        }
        let mut part = Part::new();
        let mut rows = self.stock_rows(budget, &mut part).await;
        let mut floor = None;
        if self.sp500.is_some() {
            let caps: Vec<Option<Decimal>> = rows.iter().map(|row| row.market_cap).collect();
            let (equal, value) = parts::capitalization_floor(&caps);
            part.default_size = Some(if equal { catalog::MONO } else { "market_cap" }.to_owned());
            floor = value;
        }
        part.universe_count = rows.len() as i64;
        rows.sort_by(|left, right| {
            let cap = |row: &MemberRow| row.market_cap.unwrap_or(Decimal::new(-1, 0));
            cap(right)
                .cmp(&cap(left))
                .then_with(|| left.symbol.cmp(&right.symbol))
        });
        rows.truncate(limit.max(0) as usize);
        let tiles: Vec<HeatmapTile> = rows
            .iter()
            .map(|row| HeatmapTile {
                key: row.symbol.clone(),
                symbol: row.symbol.clone(),
                name: Some(row.name.clone()),
                group: Some(row.sector.clone()),
                industry: row.industry.clone(),
                exchange: Some(row.exchange.clone()),
                instrument_id: None,
                chart_unavailable_reason: Some(US_NO_CHART.to_owned()),
                price: None,
                spark: Some(Vec::new()),
                metrics: parts::texts(&Self::fallback_metrics(row)),
                layout_weight: match (floor, row.market_cap) {
                    (Some(floor), None) => Some(to_text(floor)),
                    _ => None,
                },
                as_of_ms: None,
                error: None,
            })
            .collect();
        part.tiles = tiles;
        for metric in ["change_1h", "change_4h"] {
            part.reasons.insert(metric.to_owned(), INTRADAY.to_owned());
        }
        for metric in BAR_METRICS {
            part.reasons.insert(metric.to_owned(), NO_KEYS.to_owned());
        }
        part
    }

    /// Builds the S&P 500 from the keyless, delayed Yahoo board (Python's
    /// `_yahoo_stocks`): a configured licensed membership file wins for
    /// members, sectors and caps; Yahoo then supplies prices, returns and
    /// the missing caps.
    async fn yahoo_stocks(&self, limit: i64, budget: &Budget) -> Part {
        let mut part = Part::new();
        let Some(provider) = self.yahoo.clone() else {
            return part;
        };
        let board = self
            .yahoo_cache
            .get(
                load_fn(move || {
                    let provider = provider.clone();
                    Box::pin(async move { provider.snapshot().await })
                }),
                remaining(budget),
                None,
            )
            .await;
        part.note_cache(self.yahoo_cache.name(), &self.yahoo_cache);
        let mut caps: BTreeMap<String, Option<Decimal>> = BTreeMap::new();
        let mut members: Vec<Sp500MemberTuple> = Vec::new();
        if self.sp500.is_some() {
            for row in self.stock_rows(budget, &mut part).await {
                members.push((
                    row.symbol.clone(),
                    row.name.clone(),
                    row.sector.clone(),
                    row.industry.clone(),
                    Some(row.exchange.clone()),
                ));
                caps.insert(row.symbol, row.market_cap);
            }
        } else if let Some(board) = &board {
            part.provenance.push(HeatmapProvenance {
                field: "Membership, sector and industry".to_owned(),
                source: board.membership.clone(),
                as_of_ms: Some(board.as_of_ms as i64),
                note: Some("GICS sector and sub-industry from the list".to_owned()),
            });
            for member in &board.rows {
                members.push((
                    member.symbol.clone(),
                    member.name.clone(),
                    member.sector.clone(),
                    if member.industry.is_empty() {
                        None
                    } else {
                        Some(member.industry.clone())
                    },
                    member.exchange.clone(),
                ));
            }
        }
        let quotes: BTreeMap<String, joseph_market_feeds::yahoo::overview::Sp500Member> = board
            .as_ref()
            .map(|board| {
                board
                    .rows
                    .iter()
                    .cloned()
                    .map(|row| (row.symbol.clone(), row))
                    .collect()
            })
            .unwrap_or_default();
        for (symbol, ..) in &members {
            if caps.get(symbol).is_none_or(|cap| cap.is_none())
                && let Some(quote) = quotes.get(symbol)
            {
                caps.insert(symbol.clone(), quote.market_cap);
            }
        }
        let cap_list: Vec<Option<Decimal>> = members
            .iter()
            .map(|(symbol, ..)| caps.get(symbol).copied().flatten())
            .collect();
        let (equal, floor) = parts::capitalization_floor(&cap_list);
        part.default_size = Some(if equal { catalog::MONO } else { "market_cap" }.to_owned());
        part.universe_count = members.len() as i64;
        let tiles: Vec<HeatmapTile> = members
            .into_iter()
            .map(|(symbol, name, sector, industry, listed)| {
                let quote = quotes.get(&symbol);
                let cap = caps.get(&symbol).copied().flatten();
                let mut values: BTreeMap<String, String> = BTreeMap::new();
                if let Some(cap) = cap {
                    values.insert("market_cap".to_owned(), to_text(cap));
                }
                let mut price = None;
                let mut spark: Vec<String> = Vec::new();
                let mut error = Some("Yahoo quote unavailable".to_owned());
                let mut as_of = None;
                let mut exchange = listed.clone();
                if let Some(quote) = quote {
                    values.extend(parts::select_text(&quote.returns, &YAHOO_RETURNS));
                    price = quote.price.map(to_text);
                    spark = quote.spark.clone();
                    error = quote.source_error.map(str::to_owned);
                    as_of = quote.as_of_ms.map(|value| value as i64);
                    if exchange.is_none() {
                        exchange = quote.exchange.clone();
                    }
                }
                HeatmapTile {
                    key: symbol.clone(),
                    symbol,
                    name: Some(name),
                    group: Some(sector),
                    industry,
                    exchange,
                    instrument_id: None,
                    chart_unavailable_reason: Some(YAHOO_CHART.to_owned()),
                    price,
                    spark: Some(spark),
                    metrics: values,
                    layout_weight: match (floor, cap) {
                        (Some(floor), None) => Some(to_text(floor)),
                        _ => None,
                    },
                    as_of_ms: as_of,
                    error,
                }
            })
            .collect();
        let metric = part
            .default_size
            .clone()
            .unwrap_or_else(|| "market_cap".to_owned());
        let mut ranked = parts::rank(tiles, &metric);
        ranked.truncate(limit.max(0) as usize);
        part.tiles = ranked;
        if board.as_ref().is_some_and(|board| board.pending) {
            part.pending = true;
        }
        part.provenance.push(HeatmapProvenance {
            field: "Prices, change, performance and market cap".to_owned(),
            source: YAHOO_PRICES.to_owned(),
            as_of_ms: board.as_ref().map(|board| board.as_of_ms as i64),
            note: Some(YAHOO_NOTE.to_owned()),
        });
        for metric in ["change_1h", "change_4h"] {
            part.reasons.insert(metric.to_owned(), INTRADAY.to_owned());
        }
        for metric in YAHOO_MISSING_METRICS {
            part.reasons
                .insert(metric.to_owned(), YAHOO_MISSING.to_owned());
        }
        part
    }

    /// Cancels background loads and closes the Yahoo provider.
    pub async fn close(&self) {
        self.sp500_cache.close().await;
        self.yahoo_cache.close().await;
        if let Some(provider) = &self.yahoo {
            provider.close().await;
        }
    }
}

/// The refusal of the daily-bar metrics without keys (Python's `NO_KEYS`).
const NO_KEYS: &str =
    "needs Alpaca daily bars: set JOSEPH_ALPACA_KEY_ID and JOSEPH_ALPACA_SECRET_KEY";

/// Adapter exposing a `BinanceSpotOverview` as a heatmap overview port;
/// the market engine owns the provider and maps its errors.
pub struct SpotOverviewPort {
    /// The feed-layer board the port reads.
    inner: Arc<joseph_market_feeds::overview::BinanceSpotOverview>,
}

impl SpotOverviewPort {
    /// Wraps `inner` for the heatmap service.
    pub fn new(inner: Arc<joseph_market_feeds::overview::BinanceSpotOverview>) -> Self {
        Self { inner }
    }
}

impl OverviewPort for SpotOverviewPort {
    /// The Binance spot board type.
    type Board = SpotBoard;

    /// Fetches the current board; feed errors become heatmap errors.
    fn snapshot(&self) -> BoxFuture<'_, Result<SpotBoard, HeatmapError>> {
        Box::pin(async move {
            self.inner
                .snapshot()
                .await
                .map_err(|err| HeatmapError(err.to_string()))
        })
    }

    /// The feed owns its resources; nothing to release here.
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Adapter exposing an Upstox `NiftyOverview` as a heatmap overview port.
pub struct NiftyOverviewPort {
    /// The feed-layer board the port reads.
    inner: Arc<joseph_market_feeds::upstox::NiftyOverview>,
}

impl NiftyOverviewPort {
    /// Wraps `inner` for the heatmap service.
    pub fn new(inner: Arc<joseph_market_feeds::upstox::NiftyOverview>) -> Self {
        Self { inner }
    }
}

impl OverviewPort for NiftyOverviewPort {
    /// The NIFTY 500 board type.
    type Board = NiftyBoard;

    /// Fetches the current board; feed errors become heatmap errors.
    fn snapshot(&self) -> BoxFuture<'_, Result<NiftyBoard, HeatmapError>> {
        Box::pin(async move {
            self.inner
                .snapshot()
                .await
                .map_err(|err| HeatmapError(err.to_string()))
        })
    }

    /// The feed owns its resources; nothing to release here.
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Adapter exposing a Yahoo `YahooOverview`'s NIFTY 500 board as a heatmap
/// overview port.
pub struct YahooNiftyPort {
    /// The feed-layer overview the port reads.
    inner: Arc<joseph_market_feeds::yahoo::overview::YahooOverview>,
}

impl YahooNiftyPort {
    /// Wraps `inner` for the heatmap service.
    pub fn new(inner: Arc<joseph_market_feeds::yahoo::overview::YahooOverview>) -> Self {
        Self { inner }
    }
}

impl OverviewPort for YahooNiftyPort {
    /// The NIFTY 500 board type.
    type Board = NiftyBoard;

    /// Fetches the delayed NIFTY board; feed errors become heatmap errors.
    fn snapshot(&self) -> BoxFuture<'_, Result<NiftyBoard, HeatmapError>> {
        Box::pin(async move {
            self.inner
                .nifty500()
                .await
                .map_err(|err| HeatmapError(err.to_string()))
        })
    }

    /// The feed owns its resources; nothing to release here.
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Adapter exposing a Yahoo `YahooOverview`'s S&P 500 board as a heatmap
/// overview port.
pub struct YahooSp500Port {
    /// The feed-layer overview the port reads.
    inner: Arc<joseph_market_feeds::yahoo::overview::YahooOverview>,
}

impl YahooSp500Port {
    /// Wraps `inner` for the heatmap service.
    pub fn new(inner: Arc<joseph_market_feeds::yahoo::overview::YahooOverview>) -> Self {
        Self { inner }
    }
}

impl OverviewPort for YahooSp500Port {
    /// The S&P 500 board type.
    type Board = Sp500Board;

    /// Fetches the delayed S&P 500 board; feed errors become heatmap errors.
    fn snapshot(&self) -> BoxFuture<'_, Result<Sp500Board, HeatmapError>> {
        Box::pin(async move {
            self.inner
                .sp500()
                .await
                .map_err(|err| HeatmapError(err.to_string()))
        })
    }

    /// The feed owns its resources; nothing to release here.
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}
