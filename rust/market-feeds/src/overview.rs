// SPDX-License-Identifier: AGPL-3.0-only
//! Binance spot overview using eligible USDT pairs and UTC daily candle history.

use crate::{Binance, RestRow, exact_decimal};
use futures_util::{StreamExt, stream};
use jiff::{Span, Timestamp, civil::Date, tz::TimeZone};
use joseph_market_core::{
    MarketError,
    overview::{DailyClose, Returns},
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

const DAY_MS: u64 = 86_400_000;
const BOARD_SIZE: usize = 150;
const HISTORY_CONCURRENCY: usize = 6;
const QUOTE_TTL: Duration = Duration::from_secs(30);
const HISTORY_TTL: u64 = 3_600_000;

/// Binance USDT market board ranked by rolling quote volume.
#[derive(Clone, Debug, Serialize)]
pub struct SpotBoard {
    /// Eligible USDT pairs before capping the board at 150 rows.
    pub universe_count: usize,
    /// Local snapshot creation time in UTC milliseconds.
    pub as_of_ms: u64,
    /// Eligible pairs sorted by descending rolling turnover.
    pub rows: Vec<SpotMember>,
}

/// One spot market in the Binance overview board.
#[derive(Clone, Debug, Serialize)]
pub struct SpotMember {
    /// Exact listed Binance market identifier.
    pub symbol: String,
    /// Asset name used as the tile's short label.
    pub base_asset: String,
    /// Last traded price in USDT as an exact decimal string.
    #[serde(with = "rust_decimal::serde::str")]
    pub price: Decimal,
    /// Rolling 24-hour quote turnover in USDT as an exact decimal string.
    #[serde(with = "rust_decimal::serde::str")]
    pub quote_volume_24h: Decimal,
    /// Exchange close time of the rolling ticker window, UTC milliseconds.
    pub as_of_ms: u64,
    /// Available Joseph heatmap metric IDs with percentage decimal strings.
    pub returns: BTreeMap<&'static str, String>,
    /// Most recent closed daily prices in chronological order.
    pub spark: Vec<String>,
    /// Optional reason why a symbol lacks return history.
    pub history_error: Option<&'static str>,
}

/// Fetches one Binance board at a time and deduplicates concurrent refreshes.
pub struct BinanceSpotOverview {
    /// Read-only Binance transport.
    venue: Arc<Binance>,
    /// Last full board and daily history cache.
    state: Mutex<OverviewCache>,
}

impl BinanceSpotOverview {
    /// Creates an empty board cache backed by the public spot side of `venue`.
    pub fn new(venue: Arc<Binance>) -> Self {
        Self {
            venue,
            state: Mutex::default(),
        }
    }

    /// Fetches eligible spot pairs, recent prices and available return history.
    /// Successful results are reused for 30 seconds. Failed symbol histories
    /// remain unavailable with a reason. Global catalog or ticker errors
    /// return a market error.
    pub async fn snapshot(&self) -> Result<SpotBoard, MarketError> {
        let mut state = self.state.lock().await;
        let now = self.venue.clock.now_ms();
        if let Some(board) = state.board.as_ref()
            && now.saturating_sub(board.as_of_ms) < QUOTE_TTL.as_millis() as u64
        {
            return Ok(board.clone());
        }
        if now < state.resume_at_ms {
            return Err(MarketError::RateLimited);
        }

        let result = self.refresh(&mut state, now).await;
        match result {
            Ok(board) => {
                state.board = Some(board.clone());
                Ok(board)
            }
            Err(err) => {
                if matches!(err, MarketError::RateLimited) {
                    state.resume_at_ms = now.saturating_add(60_000);
                }
                Err(err)
            }
        }
    }

    /// Refreshes the ranked board using `now`, updating the daily history
    /// cache in `state`. Stops launching history requests on a throttle.
    async fn refresh(&self, state: &mut OverviewCache, now: u64) -> Result<SpotBoard, MarketError> {
        let date = date_at(now)?;
        let filters = [
            ("permissions", "SPOT".into()),
            ("showPermissionSets", "false".into()),
        ];
        let listings = self
            .venue
            .overview_get::<Listings>("/api/v3/exchangeInfo", &filters);
        let tickers = self
            .venue
            .overview_get::<Vec<Ticker>>("/api/v3/ticker/24hr", &[]);
        let (listings, tickers) = tokio::try_join!(listings, tickers)?;
        let mut ranked = rank(listings.symbols, tickers);
        let universe_count = ranked.len();
        ranked.truncate(BOARD_SIZE);
        if ranked.is_empty() {
            return Err(MarketError::Unavailable);
        }

        state.history.retain(|_, history| {
            history.session == date && now.saturating_sub(history.loaded_at_ms) < HISTORY_TTL
        });
        let missing: Vec<_> = ranked
            .iter()
            .filter(|row| !state.history.contains_key(&row.symbol))
            .map(|row| row.symbol.clone())
            .collect();
        let mut requests = stream::iter(missing)
            .map(|symbol| async move {
                let result = self.daily_history(&symbol, date, now).await;
                (symbol, result)
            })
            .buffer_unordered(HISTORY_CONCURRENCY);
        let mut throttled = false;
        while let Some((symbol, result)) = requests.next().await {
            match result {
                Ok(history) => {
                    state.history.insert(symbol, history);
                }
                Err(MarketError::RateLimited) => {
                    state.resume_at_ms = now.saturating_add(60_000);
                    throttled = true;
                    break;
                }
                Err(_) => {}
            }
        }
        drop(requests);

        let rows = ranked
            .into_iter()
            .map(|row| {
                let mut returns = BTreeMap::new();
                let mut spark = Vec::new();
                let mut history_error = None;
                if let Some(history) = state.history.get(&row.symbol) {
                    returns = metric_values(Returns::calculate(
                        row.price,
                        date,
                        history.utc_open,
                        &history.closed,
                    ));
                    let start = history.closed.len().saturating_sub(16);
                    spark.extend(
                        history.closed[start..]
                            .iter()
                            .map(|bar| bar.close.to_string()),
                    );
                } else {
                    history_error = Some(if throttled {
                        "Binance history rate limited"
                    } else {
                        "Binance daily history unavailable"
                    });
                }
                SpotMember {
                    symbol: row.symbol,
                    base_asset: row.base_asset,
                    price: row.price,
                    quote_volume_24h: row.quote_volume_24h,
                    as_of_ms: row.as_of_ms,
                    returns,
                    spark,
                    history_error,
                }
            })
            .collect();
        Ok(SpotBoard {
            universe_count,
            as_of_ms: now,
            rows,
        })
    }

    /// Reads at least a calendar year of completed candles and the current
    /// session's open for `symbol`. `date` and `now` use UTC.
    async fn daily_history(
        &self,
        symbol: &str,
        date: Date,
        now: u64,
    ) -> Result<CachedHistory, MarketError> {
        let start = date
            .checked_sub(Span::new().years(1).days(8))
            .map_err(|_| MarketError::Unavailable)?
            .at(0, 0, 0, 0)
            .to_zoned(TimeZone::UTC)
            .map_err(|_| MarketError::Unavailable)?
            .timestamp()
            .as_millisecond();
        let rows = self
            .venue
            .overview_get::<Vec<RestRow>>(
                "/api/v3/klines",
                &[
                    ("symbol", symbol.to_owned()),
                    ("interval", "1d".into()),
                    ("limit", "400".into()),
                    ("startTime", start.to_string()),
                    ("endTime", now.to_string()),
                ],
            )
            .await?;
        let mut utc_open = None;
        let mut closed = Vec::new();
        for row in rows {
            let day = date_at(row.0)?;
            if row.0 % DAY_MS != 0
                || row.6.checked_sub(row.0) != Some(DAY_MS - 1)
                || day > date
                || closed
                    .last()
                    .is_some_and(|prior: &DailyClose| prior.session >= day)
                || utc_open.is_some()
            {
                return Err(MarketError::Unavailable);
            }
            if day == date {
                utc_open = Some(exact_decimal(&row.1)?);
            } else {
                closed.push(DailyClose {
                    session: day,
                    close: exact_decimal(&row.4)?,
                });
            }
        }
        Ok(CachedHistory {
            loaded_at_ms: now,
            session: date,
            utc_open,
            closed,
        })
    }
}

impl Binance {
    /// Reads one bounded JSON response from the configured public spot host.
    /// `path` is an adapter-defined Binance path and `params` are encoded
    /// by reqwest. Returns RateLimited when Binance requests a pause.
    async fn overview_get<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<T, MarketError> {
        const MAX_BOARD_RESPONSE: usize = 16 * 1024 * 1024;
        let url = format!("{}{path}", self.endpoints.spot_rest.trim_end_matches('/'));
        fetch_json(self.http.get(url).query(params), MAX_BOARD_RESPONSE).await
    }
}

/// Sends a provider `request` and decodes at most `max_bytes` of JSON.
/// Maps transport, status and schema failures to market errors.
pub(crate) async fn fetch_json<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    max_bytes: usize,
) -> Result<T, MarketError> {
    let mut response = request.send().await.map_err(|_| MarketError::Unavailable)?;
    if matches!(response.status().as_u16(), 418 | 429) {
        return Err(MarketError::RateLimited);
    }
    if !response.status().is_success() {
        return Err(MarketError::Unavailable);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| MarketError::Unavailable)?
    {
        if body.len() + chunk.len() > max_bytes {
            return Err(MarketError::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| MarketError::Unavailable)
}

/// Cached board state and per-symbol daily data.
#[derive(Default)]
struct OverviewCache {
    /// Last successful board.
    board: Option<SpotBoard>,
    /// UTC milliseconds before which no request is made after a throttle.
    resume_at_ms: u64,
    /// Spot history by exchange symbol, pruned against the current universe.
    history: HashMap<String, CachedHistory>,
}

/// UTC spot closes that can be reused across successive quote refreshes.
struct CachedHistory {
    /// Local time of history retrieval in UTC milliseconds.
    loaded_at_ms: u64,
    /// UTC trading day associated with the day's open.
    session: Date,
    /// Exchange-published UTC open, when the day has started trading.
    utc_open: Option<Decimal>,
    /// Known completed closes, sorted by UTC day.
    closed: Vec<DailyClose>,
}

/// Spot exchange-info response.
#[derive(Deserialize)]
struct Listings {
    /// Listed spot pairs in the response.
    symbols: Vec<ListedPair>,
}

/// Fields needed to screen listed pairs.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedPair {
    /// Exact native trading symbol.
    symbol: String,
    /// Venue status such as TRADING or BREAK.
    status: String,
    /// Base asset ID.
    base_asset: String,
    /// Quote asset ID.
    quote_asset: String,
    /// Whether the pair is eligible for spot trading.
    is_spot_trading_allowed: bool,
}

/// Fields needed from a Binance 24-hour ticker.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ticker {
    /// Exact native trading symbol.
    symbol: String,
    /// Most recent traded price, encoded as a decimal string.
    last_price: String,
    /// Rolling quote turnover, encoded as a decimal string.
    quote_volume: String,
    /// End of the rolling ticker window, UTC milliseconds.
    close_time: u64,
}

/// A supported pair with validated price and ranking data.
struct RankedPair {
    /// Exact exchange market ID.
    symbol: String,
    /// Base asset label.
    base_asset: String,
    /// Last trade price in USDT.
    price: Decimal,
    /// Rolling turnover in USDT.
    quote_volume_24h: Decimal,
    /// Exchange observation time in UTC milliseconds.
    as_of_ms: u64,
}

/// Returns eligible listed `pairs` with usable `tickers`, sorted by
/// descending USDT turnover and then by native symbol.
fn rank(pairs: Vec<ListedPair>, tickers: Vec<Ticker>) -> Vec<RankedPair> {
    let mut eligible: HashMap<_, _> = pairs
        .into_iter()
        .filter(|pair| {
            pair.status == "TRADING"
                && pair.is_spot_trading_allowed
                && pair.quote_asset == "USDT"
                && pair.symbol == format!("{}USDT", pair.base_asset)
                && !excluded(&pair.base_asset)
        })
        .map(|pair| (pair.symbol, pair.base_asset))
        .collect();
    let mut ranked: Vec<_> = tickers
        .into_iter()
        .filter_map(|ticker| {
            let price = exact_decimal(&ticker.last_price).ok()?;
            let volume = exact_decimal(&ticker.quote_volume).ok()?;
            if price <= Decimal::ZERO || volume <= Decimal::ZERO {
                return None;
            }
            let base_asset = eligible.remove(&ticker.symbol)?;
            Some(RankedPair {
                symbol: ticker.symbol,
                base_asset,
                price,
                quote_volume_24h: volume,
                as_of_ms: ticker.close_time,
            })
        })
        .collect();
    ranked.sort_by(|left, right| {
        right
            .quote_volume_24h
            .cmp(&left.quote_volume_24h)
            .then_with(|| left.symbol.cmp(&right.symbol))
    });
    ranked
}

/// Identifies excluded stablecoins, wrapped or staked assets, and known
/// leveraged market products from their exact Binance base asset IDs.
fn excluded(base: &str) -> bool {
    matches!(
        base,
        "USDT"
            | "USDC"
            | "BUSD"
            | "FDUSD"
            | "TUSD"
            | "USDP"
            | "DAI"
            | "USDS"
            | "USDE"
            | "SUSDE"
            | "USDD"
            | "USD1"
            | "RLUSD"
            | "UST"
            | "USTC"
            | "EUR"
            | "EURI"
            | "AEUR"
            | "U"
            | "BFUSD"
            | "WBTC"
            | "WETH"
            | "WBETH"
            | "STETH"
            | "WSTETH"
            | "WEETH"
            | "CBETH"
            | "RETH"
            | "BETH"
            | "SOLVBTC"
            | "WSOL"
            | "BNSOL"
            | "JITOSOL"
            | "BTCUP"
            | "BTCDOWN"
            | "ETHUP"
            | "ETHDOWN"
            | "BNBUP"
            | "BNBDOWN"
            | "ADADOWN"
            | "ADAUP"
            | "XRPUP"
            | "XRPDOWN"
            | "BULL"
            | "BEAR"
    )
}

/// Converts `time_ms`, in UTC epoch milliseconds, to a UTC civil date.
pub(crate) fn date_at(time_ms: u64) -> Result<Date, MarketError> {
    let millis = i64::try_from(time_ms).map_err(|_| MarketError::Unavailable)?;
    let ts = Timestamp::from_millisecond(millis).map_err(|_| MarketError::Unavailable)?;
    Ok(ts.to_zoned(TimeZone::UTC).date())
}

/// Encodes available `returns` using the Joseph heatmap metric IDs.
pub(crate) fn metric_values(returns: Returns) -> BTreeMap<&'static str, String> {
    [
        ("change_1d", returns.day),
        ("perf_1w", returns.week),
        ("perf_1m", returns.month),
        ("perf_3m", returns.quarter),
        ("perf_6m", returns.half_year),
        ("perf_ytd", returns.year_to_date),
        ("perf_1y", returns.year),
    ]
    .into_iter()
    .filter_map(|(id, value)| value.map(|value| (id, value.to_string())))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Creates one spot listing for a given base asset and trading status.
    fn pair(asset: &str, status: &str) -> ListedPair {
        ListedPair {
            symbol: format!("{asset}USDT"),
            status: status.into(),
            base_asset: asset.into(),
            quote_asset: "USDT".into(),
            is_spot_trading_allowed: true,
        }
    }

    /// Creates a ticker with quote volume encoded as a decimal string.
    fn ticker(asset: &str, turnover: &str) -> Ticker {
        Ticker {
            symbol: format!("{asset}USDT"),
            last_price: "1.05".into(),
            quote_volume: turnover.into(),
            close_time: 1,
        }
    }

    /// Verifies exact turnover sorting and excludes non-trading or wrapped products.
    #[test]
    fn ranks_liquid_spot_pairs_without_confusing_suffixes() {
        let listings = [
            pair("USDC", "TRADING"),
            pair("BTC", "TRADING"),
            pair("WBETH", "TRADING"),
            pair("DORMANT", "BREAK"),
            pair("JUP", "TRADING"),
        ];
        let tickers = [
            ticker("USDC", "3000"),
            ticker("BTC", "11.123456789"),
            ticker("WBETH", "2000"),
            ticker("DORMANT", "200"),
            ticker("JUP", "11.123456790"),
        ];
        let rows = rank(listings.into(), tickers.into());
        let symbols: Vec<_> = rows.iter().map(|row| row.symbol.as_str()).collect();
        assert_eq!(symbols, ["JUPUSDT", "BTCUSDT"]);
    }
}
