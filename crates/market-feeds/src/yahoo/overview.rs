// SPDX-License-Identifier: MIT
//! S&P 500 and NIFTY 500 overview boards from public constituent lists and
//! Yahoo's delayed prices.
//!
//! Membership comes from the public lists: the S&P 500 from the
//! `datasets/s-and-p-500-companies` CSV (GICS sector and sub-industry) and
//! the NIFTY 500 from NSE Indices' constituent CSV (NSE industry, `EQ`
//! series only). A list is fetched once a week; a failed fetch keeps the last
//! good list, and without one the board uses the copy shipped in
//! `data/yahoo/`, refreshed by `tools/refresh_overview_fallbacks.py`.
//!
//! Prices and returns come from Yahoo's spark endpoint, twenty symbols a
//! request: two years of daily closes once an hour and per exchange date,
//! and five days at each quote refresh (every 60 seconds). Every period the
//! boards support (1D, 1W, 1M, 3M, 6M, YTD, 1Y) uses the exchange-calendar
//! rules of [`joseph_market_core::overview::Returns`]. US prices stay on the
//! regular session and measure the day from the previous session's close;
//! Indian prices take Yahoo's own day change, which counts sessions its
//! daily bars skip, matched to the nearest recent close.
//!
//! Market capitalization is sized as OpenTern does: shares are Yahoo's
//! market cap over its price, from batch quotes with the session crumb once
//! a day, and the cap is those shares times the current price. Without them
//! the cap stays missing; Market then sizes by the smallest known cap or
//! equally. Every board is labelled delayed.
//!
//! Yahoo's sparks carry the same partially adjusted splits as its charts
//! (TRENT's closes drop by its 3:2 bonus ratio on 1 January 2026). A member
//! whose two-year closes move 18% or more overnight is checked against its
//! listed splits with one chart request, and the corrections of
//! [`super::corporate`] are applied to its closes before the returns are
//! computed. A failed or ambiguous check is reported on the tile.

use super::{
    batch_quotes,
    chart::{Spark, parse_chart, parse_spark},
    client::Client,
    corporate::{self, Listed as Split, Point},
    symbols::{nse_instrument, us_exchange, us_instrument, us_listed_exchange},
};
use crate::{overview::metric_values, upstox::NiftyBoard, upstox::NiftyMember};
use futures_util::{StreamExt, stream};
use jiff::civil::Date;
use joseph_contracts::MarketType;
use joseph_market_core::{
    Clock, MarketError,
    calendar::{ExchangeCalendar, XNSE, XNYS},
    overview::{DailyClose, Returns},
};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};
use tokio::sync::Mutex;

/// Shipped S&P 500 constituent list.
const SP500_FALLBACK: &str = include_str!("../../data/yahoo/sp500.csv");
/// Shipped NIFTY 500 constituent list.
const NIFTY500_FALLBACK: &str = include_str!("../../data/yahoo/nifty500.csv");
/// Fewest members a fetched list must have.
const MIN_MEMBERS: usize = 400;
/// Most members a list may have.
const MAX_MEMBERS: usize = 550;
/// Largest constituent file accepted.
const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
/// Lifetime of a fetched constituent list (one week).
const MEMBERS_TTL_MS: u64 = 7 * 86_400_000;
/// Lifetime of a board's quotes.
const QUOTE_TTL_MS: u64 = 60_000;
/// Lifetime of a member's two-year history.
const HISTORY_TTL_MS: u64 = 3_600_000;
/// Lifetime of share counts and exchanges.
const SHARES_TTL_MS: u64 = 86_400_000;
/// Symbols per spark request (Yahoo's limit).
const SPARK_BATCH: usize = 20;
/// Spark requests in flight.
const SPARK_CONCURRENCY: usize = 4;
/// Completed closes shown in a tile's spark line.
const SPARK_POINTS: usize = 16;
/// Overnight close-to-close move that triggers a split check (18%).
const SPLIT_CHECK_MOVE: f64 = 1.2;
/// Split checks (one chart request each) one refresh may make.
const SPLIT_CHECKS: usize = 40;
/// Relative tolerance matching Yahoo's rounded day change to a close.
const DAY_MATCH: Decimal = Decimal::from_parts(2, 0, 0, false, 4);

/// S&P 500 prices, returns and provenance for one refresh.
#[derive(Clone, Debug, Serialize)]
pub struct Sp500Board {
    /// Snapshot time in UTC epoch milliseconds.
    pub as_of_ms: u64,
    /// Number of constituents in the list.
    pub universe_count: usize,
    /// Constituents in list order.
    pub rows: Vec<Sp500Member>,
    /// Whether more histories remain to load.
    pub pending: bool,
    /// Price source, always `yahoo`.
    pub source: &'static str,
    /// Always true: Yahoo's prices are delayed.
    pub delayed: bool,
    /// Where the membership and sectors came from.
    pub membership: String,
}

/// One S&P 500 constituent.
#[derive(Clone, Debug, Serialize)]
pub struct Sp500Member {
    /// Ticker in the exchange (Alpaca) form, such as `BRK.B`.
    pub symbol: String,
    /// Company name from the list.
    pub name: String,
    /// GICS sector from the list.
    pub sector: String,
    /// GICS sub-industry from the list.
    pub industry: String,
    /// Listing exchange label (`Nasdaq`, `NYSE`, `NYSE Arca`, `NYSE
    /// American`, `Cboe BZX`), when known.
    pub exchange: Option<String>,
    /// Joseph instrument ID (`nasdaq:stock:AAPL`), when the exchange is known.
    pub instrument_id: Option<String>,
    /// Latest regular-session price in USD.
    #[serde(with = "rust_decimal::serde::str_option")]
    pub price: Option<Decimal>,
    /// Market capitalization in USD.
    #[serde(with = "rust_decimal::serde::str_option")]
    pub market_cap: Option<Decimal>,
    /// Exchange observation time in UTC milliseconds (the session's start).
    pub as_of_ms: Option<u64>,
    /// Period return metric IDs with percent decimal strings.
    pub returns: BTreeMap<&'static str, String>,
    /// Up to sixteen completed session closes, oldest first.
    pub spark: Vec<String>,
    /// Reason when price or history is unavailable.
    pub source_error: Option<&'static str>,
}

/// The two boards.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Index {
    /// S&P 500 in USD.
    Sp500,
    /// NIFTY 500 in INR.
    Nifty500,
}

impl Index {
    /// Returns the exchange calendar of the members.
    fn calendar(self) -> &'static ExchangeCalendar {
        match self {
            Self::Sp500 => &XNYS,
            Self::Nifty500 => &XNSE,
        }
    }

    /// Returns the shipped list.
    fn fallback(self) -> &'static str {
        match self {
            Self::Sp500 => SP500_FALLBACK,
            Self::Nifty500 => NIFTY500_FALLBACK,
        }
    }

    /// Parses a constituent list `text` of this index.
    fn parse(self, text: &str) -> Vec<Listed> {
        match self {
            Self::Sp500 => parse_sp500(text),
            Self::Nifty500 => parse_nifty500(text),
        }
    }

    /// Describes a membership `origin` for provenance.
    fn membership(self, origin: Origin) -> String {
        match (self, origin) {
            (Self::Sp500, Origin::Live) => {
                "S&P 500 constituents from datasets/s-and-p-500-companies (public domain)".into()
            }
            (Self::Sp500, Origin::Shipped) => {
                "Shipped S&P 500 constituent list (datasets/s-and-p-500-companies)".into()
            }
            (Self::Nifty500, Origin::Live) => "NIFTY 500 constituents from niftyindices.com".into(),
            (Self::Nifty500, Origin::Shipped) => {
                "Shipped NIFTY 500 constituent list (niftyindices.com)".into()
            }
        }
    }
}

/// Where a membership list came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Origin {
    /// Fetched from the publisher.
    Live,
    /// The copy shipped with Joseph.
    Shipped,
}

/// One constituent of a list.
#[derive(Clone, Debug, PartialEq)]
struct Listed {
    /// Symbol as the publisher writes it (`BRK.B`, `M&M`).
    symbol: String,
    /// Company name.
    name: String,
    /// Sector (S&P 500) or NSE industry (NIFTY 500).
    sector: String,
    /// Sub-industry (S&P 500) or NSE industry (NIFTY 500).
    industry: String,
    /// Listing exchange named by the list, if any.
    exchange: Option<String>,
}

impl Listed {
    /// Returns the Yahoo ticker of this member of `index`.
    fn ticker(&self, index: Index) -> String {
        match index {
            Index::Sp500 => self.symbol.replace('.', "-"),
            Index::Nifty500 => format!("{}.NS", self.symbol),
        }
    }
}

/// Reads `text` as CSV rows keyed by trimmed header names.
fn rows(text: &str) -> Vec<HashMap<String, String>> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(text.as_bytes());
    let Ok(headers) = reader.headers().cloned() else {
        return Vec::new();
    };
    reader
        .records()
        .filter_map(Result::ok)
        .map(|record| {
            headers
                .iter()
                .zip(record.iter())
                .map(|(name, value)| {
                    (
                        name.trim_start_matches('\u{feff}').to_owned(),
                        value.to_owned(),
                    )
                })
                .collect()
        })
        .collect()
}

/// Parses the S&P 500 list: `Symbol`, `Security`, `GICS Sector`,
/// `GICS Sub-Industry` and an optional `Exchange`.
fn parse_sp500(text: &str) -> Vec<Listed> {
    rows(text)
        .into_iter()
        .filter_map(|row| {
            let field = |name: &str| row.get(name).map(String::as_str).unwrap_or_default();
            let symbol = field("Symbol");
            let sector = field("GICS Sector");
            if symbol.is_empty() || sector.is_empty() {
                return None;
            }
            Some(Listed {
                symbol: symbol.to_owned(),
                name: field("Security").to_owned(),
                sector: sector.to_owned(),
                industry: field("GICS Sub-Industry").to_owned(),
                exchange: Some(field("Exchange").to_owned()).filter(|value| !value.is_empty()),
            })
        })
        .collect()
}

/// Parses the NIFTY 500 list: `Company Name`, `Industry`, `Symbol` and
/// `Series` (only `EQ` or blank rows are kept).
fn parse_nifty500(text: &str) -> Vec<Listed> {
    rows(text)
        .into_iter()
        .filter_map(|row| {
            let field = |name: &str| row.get(name).map(String::as_str).unwrap_or_default();
            let symbol = field("Symbol");
            let industry = field("Industry");
            let series = field("Series");
            if symbol.is_empty() || industry.is_empty() || !(series.is_empty() || series == "EQ") {
                return None;
            }
            Some(Listed {
                symbol: symbol.to_owned(),
                name: field("Company Name").to_owned(),
                sector: industry.to_owned(),
                industry: industry.to_owned(),
                exchange: Some("NSE".to_owned()),
            })
        })
        .collect()
}

/// Returns `members` with duplicates removed (first wins) when the list has
/// a plausible size, else None.
fn plausible(members: Vec<Listed>) -> Option<Vec<Listed>> {
    let mut seen = HashSet::new();
    let unique: Vec<Listed> = members
        .into_iter()
        .filter(|member| seen.insert(member.symbol.clone()))
        .collect();
    (MIN_MEMBERS..=MAX_MEMBERS)
        .contains(&unique.len())
        .then_some(unique)
}

/// A member's cached two-year closes.
struct History {
    /// Exchange date it was loaded for.
    day: Date,
    /// Load time in UTC epoch milliseconds.
    loaded_ms: u64,
    /// Closes by exchange date.
    closes: BTreeMap<Date, Decimal>,
    /// Split corrections: closes before the date are divided by the factor.
    corrections: Vec<(Date, Decimal)>,
    /// Why the split check could not confirm the closes, if it failed.
    check_error: Option<&'static str>,
}

/// Returns whether `closes` move by a split-sized ratio between two
/// consecutive sessions.
fn needs_split_check(closes: &BTreeMap<Date, Decimal>) -> bool {
    closes
        .values()
        .zip(closes.values().skip(1))
        .any(|(before, after)| match (before.to_f64(), after.to_f64()) {
            (Some(before), Some(after)) if before > 0.0 && after > 0.0 => {
                (before / after).ln().abs() >= SPLIT_CHECK_MOVE.ln()
            }
            _ => false,
        })
}

/// Returns the closes of `closes` divided by the factors of `corrections`
/// whose date is after each close's date.
fn corrected(
    closes: &BTreeMap<Date, Decimal>,
    corrections: &[(Date, Decimal)],
) -> BTreeMap<Date, Decimal> {
    closes
        .iter()
        .map(|(day, close)| {
            let factor = corrections
                .iter()
                .filter(|(from, _)| day < from)
                .fold(Decimal::ONE, |factor, (_, value)| factor * value);
            let close = if factor == Decimal::ONE {
                *close
            } else {
                close
                    .checked_div(factor)
                    .map_or(*close, |value| value.round_dp(8).normalize())
            };
            (*day, close)
        })
        .collect()
}

/// A member's shares and listing from batch quotes.
#[derive(Clone, Default)]
struct Shares {
    /// Shares outstanding implied by market cap over price.
    shares: Option<Decimal>,
    /// Yahoo exchange code.
    exchange: Option<String>,
    /// Yahoo instrument type.
    quote_type: Option<String>,
}

/// One board's caches.
#[derive(Default)]
struct BoardState {
    /// Constituents, their origin and load time.
    members: Option<(Vec<Listed>, Origin, u64)>,
    /// Last built rows by quote time.
    built: Option<(u64, Built)>,
    /// Two-year histories by Yahoo ticker.
    history: HashMap<String, History>,
    /// Latest sparks by Yahoo ticker.
    sparks: HashMap<String, Spark>,
    /// Shares and listings by Yahoo ticker.
    shares: HashMap<String, Shares>,
    /// When the shares were loaded.
    shares_loaded_ms: u64,
    /// When loading the shares was last tried.
    shares_tried_ms: u64,
}

/// One member's computed tile values.
#[derive(Clone, Debug)]
struct Tile {
    /// Member as listed.
    listed: Listed,
    /// Yahoo exchange code, when known.
    exchange_code: Option<String>,
    /// Yahoo instrument type, when known.
    quote_type: Option<String>,
    /// Latest price.
    price: Option<Decimal>,
    /// Market capitalization.
    market_cap: Option<Decimal>,
    /// Session start of the latest price.
    as_of_ms: Option<u64>,
    /// Return metrics.
    returns: BTreeMap<&'static str, String>,
    /// Recent closes.
    spark: Vec<String>,
    /// Missing-data reason.
    source_error: Option<&'static str>,
}

/// A built board before its index-specific shape.
#[derive(Clone, Debug)]
struct Built {
    /// Tiles in list order.
    tiles: Vec<Tile>,
    /// Whether loads remain.
    pending: bool,
    /// Membership description.
    membership: String,
}

/// Yahoo-backed S&P 500 and NIFTY 500 boards with their caches.
pub struct YahooOverview {
    /// Yahoo client shared with the chart source.
    client: Arc<Client>,
    /// Snapshot clock.
    clock: Arc<dyn Clock>,
    /// S&P 500 caches.
    sp500: Mutex<BoardState>,
    /// NIFTY 500 caches.
    nifty500: Mutex<BoardState>,
}

impl YahooOverview {
    /// Creates empty boards over `client`, timed by `clock`.
    pub(crate) fn new(client: Arc<Client>, clock: Arc<dyn Clock>) -> Self {
        Self {
            client,
            clock,
            sp500: Mutex::default(),
            nifty500: Mutex::default(),
        }
    }

    /// Returns the S&P 500 board, cached for 60 seconds. Returns
    /// RateLimited while Yahoo pauses requests and Unavailable when no
    /// member has a price.
    pub async fn sp500(&self) -> Result<Sp500Board, MarketError> {
        let (as_of_ms, built) = self.board(Index::Sp500).await?;
        let rows = built
            .tiles
            .into_iter()
            .map(|tile| {
                let listing = tile
                    .exchange_code
                    .as_deref()
                    .and_then(us_exchange)
                    .or_else(|| tile.listed.exchange.as_deref().and_then(us_listed_exchange));
                let market_type = if tile.quote_type.as_deref() == Some("ETF") {
                    MarketType::Etf
                } else {
                    MarketType::Stock
                };
                Sp500Member {
                    instrument_id: listing
                        .and_then(|(venue, _)| {
                            us_instrument(venue, market_type, &tile.listed.symbol)
                        })
                        .map(|instrument| instrument.to_string()),
                    exchange: listing.map(|(_, label)| label.to_owned()),
                    symbol: tile.listed.symbol,
                    name: tile.listed.name,
                    sector: tile.listed.sector,
                    industry: tile.listed.industry,
                    price: tile.price,
                    market_cap: tile.market_cap,
                    as_of_ms: tile.as_of_ms,
                    returns: tile.returns,
                    spark: tile.spark,
                    source_error: tile.source_error,
                }
            })
            .collect::<Vec<_>>();
        Ok(Sp500Board {
            as_of_ms,
            universe_count: rows.len(),
            rows,
            pending: built.pending,
            source: "yahoo",
            delayed: true,
            membership: built.membership,
        })
    }

    /// Returns the NIFTY 500 board in the shape of the Upstox board, cached
    /// for 60 seconds. Errors as [`Self::sp500`].
    pub async fn nifty500(&self) -> Result<NiftyBoard, MarketError> {
        let (as_of_ms, built) = self.board(Index::Nifty500).await?;
        let rows = built
            .tiles
            .into_iter()
            .map(|tile| NiftyMember {
                instrument_id: nse_instrument(&tile.listed.symbol, MarketType::Stock)
                    .map(|instrument| instrument.to_string()),
                symbol: tile.listed.symbol,
                name: tile.listed.name,
                industry: tile.listed.industry,
                price: tile.price,
                market_cap: tile.market_cap,
                as_of_ms: tile.as_of_ms,
                returns: tile.returns,
                spark: tile.spark,
                source_error: tile.source_error,
            })
            .collect::<Vec<_>>();
        Ok(NiftyBoard {
            as_of_ms,
            universe_count: rows.len(),
            rows,
            pending: built.pending,
            source: "yahoo",
            delayed: true,
            membership: built.membership,
        })
    }

    /// Returns the cached board of `index` or refreshes it.
    async fn board(&self, index: Index) -> Result<(u64, Built), MarketError> {
        let mut state = match index {
            Index::Sp500 => self.sp500.lock().await,
            Index::Nifty500 => self.nifty500.lock().await,
        };
        let now = self.clock.now_ms();
        if let Some((at, built)) = state.built.as_ref()
            && now.saturating_sub(*at) < QUOTE_TTL_MS
        {
            return Ok((*at, built.clone()));
        }
        let built = self.refresh(index, &mut state, now).await?;
        state.built = Some((now, built.clone()));
        Ok((now, built))
    }

    /// Returns the members of `index`, refetching a list older than a week
    /// and falling back to the last good or the shipped list.
    async fn members(
        &self,
        index: Index,
        state: &mut BoardState,
        now: u64,
    ) -> (Vec<Listed>, Origin) {
        if let Some((members, origin, loaded)) = &state.members
            && now.saturating_sub(*loaded) < MEMBERS_TTL_MS
        {
            return (members.clone(), *origin);
        }
        let url = match index {
            Index::Sp500 => &self.client.endpoints.sp500_members,
            Index::Nifty500 => &self.client.endpoints.nifty500_members,
        };
        let fetched = self
            .client
            .text(url, MAX_LIST_BYTES)
            .await
            .ok()
            .and_then(|text| plausible(index.parse(&text)));
        let (mut members, origin) = match (fetched, state.members.take()) {
            (Some(members), _) => (members, Origin::Live),
            (None, Some((members, origin, _))) => (members, origin),
            (None, None) => (
                plausible(index.parse(index.fallback())).unwrap_or_default(),
                Origin::Shipped,
            ),
        };
        if index == Index::Sp500 {
            // The live list does not say where each member trades; the
            // shipped one does.
            let known: HashMap<String, String> = parse_sp500(SP500_FALLBACK)
                .into_iter()
                .filter_map(|listed| Some((listed.symbol, listed.exchange?)))
                .collect();
            for member in &mut members {
                if member.exchange.is_none() {
                    member.exchange = known.get(&member.symbol).cloned();
                }
            }
        }
        state.members = Some((members.clone(), origin, now));
        (members, origin)
    }

    /// Reads sparks of `tickers` over `range`, four requests at a time.
    /// Returns the sparks read and whether Yahoo throttled.
    async fn sparks(&self, tickers: &[String], range: &str) -> (HashMap<String, Spark>, bool) {
        let batches: Vec<String> = tickers
            .chunks(SPARK_BATCH)
            .map(|batch| batch.join(","))
            .collect();
        let range = range.to_owned();
        let mut requests = stream::iter(batches)
            .map(|symbols| {
                let range = range.clone();
                async move {
                    let query = [
                        ("symbols", symbols),
                        ("range", range),
                        ("interval", "1d".to_owned()),
                    ];
                    let body = self.client.get("/v8/finance/spark", &query, false).await?;
                    parse_spark(&body)
                }
            })
            .buffer_unordered(SPARK_CONCURRENCY);
        let mut out = HashMap::new();
        let mut throttled = false;
        while let Some(result) = requests.next().await {
            match result {
                Ok(sparks) => out.extend(sparks),
                Err(MarketError::RateLimited) => {
                    throttled = true;
                    break;
                }
                Err(_) => {}
            }
        }
        (out, throttled)
    }

    /// Checks the daily bars of `ticker` on `calendar` against its listed
    /// splits with one chart request. Returns the corrections (closes before
    /// the date are divided by the factor) and, when the evidence was
    /// ambiguous, the reason to report.
    async fn split_check(
        &self,
        calendar: &ExchangeCalendar,
        ticker: &str,
    ) -> Result<(Vec<(Date, Decimal)>, Option<&'static str>), MarketError> {
        let body = self
            .client
            .get(
                &format!("/v8/finance/chart/{}", super::encode(ticker)),
                &[
                    ("range", "2y".to_owned()),
                    ("interval", "1d".to_owned()),
                    ("events", "split".to_owned()),
                ],
                false,
            )
            .await?;
        let chart = parse_chart(&body)?;
        let day = |ts_ms: u64| calendar.local_day(ts_ms + 3 * 3_600_000);
        let points: Vec<Point> = chart
            .bars
            .iter()
            .filter_map(|bar| {
                Some(Point {
                    start_ms: bar.ts_ms,
                    end_ms: bar.ts_ms + 1,
                    day: day(bar.ts_ms)?,
                    open: bar.open.to_f64()?,
                    close: bar.close.to_f64()?,
                })
            })
            .collect();
        let splits: Vec<Split> = chart
            .splits
            .iter()
            .filter_map(|split| {
                Some(Split {
                    day: day(split.ts_ms)?,
                    ratio: split.ratio,
                })
            })
            .collect();
        let report = corporate::plan(&points, &splits);
        let corrections = report
            .corrections
            .iter()
            .filter_map(|correction| Some((day(correction.from_ms)?, correction.factor)))
            .collect();
        let anomaly = (!report.anomalies.is_empty()).then_some(SPLIT_AMBIGUOUS);
        Ok((corrections, anomaly))
    }

    /// Refreshes `index` at UTC time `now`, updating `state`.
    async fn refresh(
        &self,
        index: Index,
        state: &mut BoardState,
        now: u64,
    ) -> Result<Built, MarketError> {
        if now < self.client.throttle.paused_until() {
            return Err(MarketError::RateLimited);
        }
        let calendar = index.calendar();
        let (members, origin) = self.members(index, state, now).await;
        if members.is_empty() {
            return Err(MarketError::Unavailable);
        }
        let today = calendar.local_day(now).ok_or(MarketError::Unavailable)?;
        let tickers: Vec<String> = members.iter().map(|member| member.ticker(index)).collect();
        let wanted: HashSet<&String> = tickers.iter().collect();
        state.history.retain(|ticker, history| {
            wanted.contains(ticker)
                && history.day == today
                && now.saturating_sub(history.loaded_ms) < HISTORY_TTL_MS
        });
        let (stale, fresh): (Vec<String>, Vec<String>) = tickers
            .iter()
            .cloned()
            .partition(|ticker| !state.history.contains_key(ticker));
        let (long, long_throttled) = self.sparks(&stale, "2y").await;
        let (short, short_throttled) = if long_throttled {
            (HashMap::new(), true)
        } else {
            self.sparks(&fresh, "5d").await
        };
        let mut checks = 0;
        for (ticker, spark) in &long {
            let closes = closes(calendar, spark);
            let (corrections, check_error) = if !needs_split_check(&closes) {
                (Vec::new(), None)
            } else if checks < SPLIT_CHECKS {
                checks += 1;
                match self.split_check(calendar, ticker).await {
                    Ok(found) => found,
                    Err(_) => (Vec::new(), Some(SPLIT_CHECK_FAILED)),
                }
            } else {
                (Vec::new(), Some(SPLIT_CHECK_FAILED))
            };
            state.history.insert(
                ticker.clone(),
                History {
                    day: today,
                    loaded_ms: now,
                    closes,
                    corrections,
                    check_error,
                },
            );
        }
        for (ticker, spark) in long.into_iter().chain(short) {
            state.sparks.insert(ticker, spark);
        }
        state.sparks.retain(|ticker, _| wanted.contains(ticker));
        let due = now.saturating_sub(state.shares_loaded_ms) >= SHARES_TTL_MS
            || state.shares.len() * 10 < tickers.len() * 9;
        if due && now.saturating_sub(state.shares_tried_ms) >= HISTORY_TTL_MS {
            state.shares_tried_ms = now;
            if let Ok(quotes) = batch_quotes(&self.client, &tickers).await {
                for quote in quotes {
                    let shares = match (quote.market_cap, quote.price) {
                        (Some(cap), Some(price)) if price > Decimal::ZERO => cap.checked_div(price),
                        _ => None,
                    };
                    state.shares.insert(
                        quote.symbol,
                        Shares {
                            shares,
                            exchange: quote.exchange,
                            quote_type: quote.quote_type,
                        },
                    );
                }
                state.shares_loaded_ms = now;
            }
        }
        let tiles: Vec<Tile> = members
            .into_iter()
            .zip(&tickers)
            .map(|(listed, ticker)| {
                tile(
                    index,
                    listed,
                    state.sparks.get(ticker),
                    state.history.get(ticker),
                    state.shares.get(ticker).cloned().unwrap_or_default(),
                )
            })
            .collect();
        if tiles.iter().all(|tile| tile.price.is_none()) {
            return Err(if long_throttled || short_throttled {
                MarketError::RateLimited
            } else {
                MarketError::Unavailable
            });
        }
        Ok(Built {
            pending: long_throttled || short_throttled,
            tiles,
            membership: index.membership(origin),
        })
    }
}

/// Tile note when a split check could not run.
const SPLIT_CHECK_FAILED: &str =
    "Yahoo split check unavailable; long-period returns may include an unadjusted split";
/// Tile note when a split check found ambiguous evidence.
const SPLIT_AMBIGUOUS: &str =
    "Yahoo split evidence ambiguous; long-period returns may include a bad print";

/// Returns the closes of `spark` by exchange date on `calendar`.
fn closes(calendar: &ExchangeCalendar, spark: &Spark) -> BTreeMap<Date, Decimal> {
    spark
        .times
        .iter()
        .zip(&spark.closes)
        .filter_map(|(time, close)| {
            let close = (*close)?;
            (close > Decimal::ZERO).then_some((calendar.local_day(time + 3 * 3_600_000)?, close))
        })
        .collect()
}

/// Builds the tile of `listed` in `index` from its latest `spark`, cached
/// two-year `history` and `shares`.
fn tile(
    index: Index,
    listed: Listed,
    spark: Option<&Spark>,
    history: Option<&History>,
    shares: Shares,
) -> Tile {
    let mut tile = Tile {
        listed,
        exchange_code: shares.exchange,
        quote_type: shares.quote_type,
        price: None,
        market_cap: None,
        as_of_ms: None,
        returns: BTreeMap::new(),
        spark: Vec::new(),
        source_error: Some("Yahoo quote unavailable"),
    };
    let Some(spark) = spark else {
        return tile;
    };
    let calendar = index.calendar();
    let mut by_day = history
        .map(|history| history.closes.clone())
        .unwrap_or_default();
    by_day.extend(closes(calendar, spark));
    if let Some(history) = history
        && !history.corrections.is_empty()
    {
        by_day = corrected(&by_day, &history.corrections);
    }
    let Some((session_ms, session)) = spark
        .times
        .last()
        .and_then(|time| Some((*time, calendar.local_day(time + 3 * 3_600_000)?)))
    else {
        return tile;
    };
    let latest_close = spark.closes.iter().rev().find_map(|close| *close);
    let price = match index {
        Index::Sp500 => spark
            .closes
            .last()
            .copied()
            .flatten()
            .or(spark.fullday_price),
        Index::Nifty500 => spark.fullday_price.or(latest_close),
    };
    let Some(price) = price.filter(|price| *price > Decimal::ZERO) else {
        return tile;
    };
    let closed: Vec<DailyClose> = by_day
        .range(..session)
        .map(|(day, close)| DailyClose {
            session: *day,
            close: *close,
        })
        .collect();
    let previous = closed.last().map(|bar| bar.close);
    let baseline = match (index, spark.fullday_change_percent) {
        (Index::Nifty500, Some(change)) => {
            let implied = (Decimal::ONE_HUNDRED + change)
                .checked_div(Decimal::ONE_HUNDRED)
                .and_then(|growth| price.checked_div(growth))
                .filter(|base| *base > Decimal::ZERO);
            implied.map(|base| {
                closed
                    .iter()
                    .rev()
                    .take(3)
                    .map(|bar| bar.close)
                    .find(|close| ((*close - base) / base).abs() < DAY_MATCH)
                    .unwrap_or(base)
            })
        }
        _ => previous,
    };
    tile.price = Some(price);
    tile.as_of_ms = Some(session_ms);
    tile.market_cap = shares
        .shares
        .and_then(|count| count.checked_mul(price))
        .map(|cap| cap.round_dp(0));
    tile.returns = metric_values(Returns::calculate(price, session, baseline, &closed));
    tile.spark = closed[closed.len().saturating_sub(SPARK_POINTS)..]
        .iter()
        .map(|bar| bar.close.normalize().to_string())
        .collect();
    tile.source_error = match history {
        None => Some("Yahoo daily history unavailable; long-period returns pending"),
        Some(history) => history.check_error,
    };
    tile
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses both list formats, keeps EQ series only and fills nothing in.
    #[test]
    fn parses_constituent_lists() {
        let sp = parse_sp500(
            "Symbol,Security,GICS Sector,GICS Sub-Industry,Headquarters Location\n\
             BRK.B,Berkshire Hathaway,Financials,Multi-Sector Holdings,\"Omaha, Nebraska\"\n\
             ,Missing,Financials,X,Y\n",
        );
        assert_eq!(sp.len(), 1);
        assert_eq!(sp[0].ticker(Index::Sp500), "BRK-B");
        assert_eq!(sp[0].exchange, None);
        let nifty = parse_nifty500(
            "Company Name,Industry,Symbol,Series,ISIN Code\n\
             Mahindra & Mahindra Ltd.,Automobile and Auto Components,M&M,EQ,INE101A01026\n\
             Example Ltd.,Capital Goods,EXAMPLE,BE,INE000000001\n",
        );
        assert_eq!(nifty.len(), 1);
        assert_eq!(nifty[0].ticker(Index::Nifty500), "M&M.NS");
        assert!(plausible(sp).is_none());
    }

    /// The shipped lists parse to full, unique memberships.
    #[test]
    fn shipped_lists_are_complete() {
        let sp = plausible(parse_sp500(SP500_FALLBACK)).unwrap();
        assert!(sp.len() >= 500);
        assert!(sp.iter().filter(|member| member.exchange.is_some()).count() > 490);
        let nifty = plausible(parse_nifty500(NIFTY500_FALLBACK)).unwrap();
        assert!(nifty.len() >= 495);
    }
}
