// SPDX-License-Identifier: MIT
//! Licensed news and entity sentiment from the Marketaux API: the port
//! of the Python service's `market_data/adapters/marketaux` client with
//! its free-tier budget, its four-hour cache and its freshness notes.
//!
//! One `GET /v1/news/all` request per symbol (or category) serves both
//! use cases, because the articles are the news and their `entities[]`
//! sentiment scores are the sentiment. A spent budget or a failing
//! provider degrades to a `stale` or `unavailable` note instead of
//! raising; missing configuration is the one exception and answers the
//! 503 `VENUE_UNAVAILABLE` naming `JOSEPH_MARKETAUX_API_KEY`.

use super::models::{NewsItem, NewsSummary, SentimentArticle, SentimentReport};
use super::num::{iso_date, iso_timestamp, py_str, py_str_or, py_str_or_two};
use crate::api::error::V1Error;
use axum::http::StatusCode;
use futures_util::future::BoxFuture;
use joseph_market_core::{Clock, MarketError};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::RwLock;

/// Provider origin (no trailing slash), the Python client's `API_URL`.
pub const API_URL: &str = "https://api.marketaux.com";
/// The licensed news endpoint, the Python client's `NEWS_PATH`.
pub const NEWS_PATH: &str = "/v1/news/all";
/// Provenance label carried by every response.
pub const SOURCE: &str = "marketaux";
/// Articles per live fetch (the ported service's free-plan shape).
pub const ARTICLES_PER_REQUEST: i64 = 3;
/// Live Marketaux requests allowed per UTC day (the free tier allows
/// about 100), the Python config's `DEFAULT_DAILY_BUDGET`.
pub const DEFAULT_DAILY_BUDGET: i64 = 90;
/// How long fetched articles stay fresh (four hours, ported).
const TTL_MS: u64 = 4 * 3_600 * 1_000;
/// Cached article lists kept in memory (the oldest is evicted beyond).
const CACHE_MAX_ENTRIES: usize = 500;
/// Character cap of a news item summary (ported).
const SUMMARY_CHARS: usize = 300;
/// Character cap of a top-post title (ported).
const TITLE_CHARS: usize = 120;
/// Articles carried in the sentiment report's top list (ported).
const TOP_POSTS: usize = 5;
/// Score edge of a `Strongly` verdict (ported).
const STRONG_EDGE: f64 = 0.2;
/// Score edge of a directional (non-neutral) verdict (ported).
const DIRECTIONAL_EDGE: f64 = 0.05;
/// Text search behind the no-symbol crypto category feed (ported).
const CRYPTO_SEARCH: &str = "cryptocurrency OR bitcoin";
/// Suffixes of exchange-style crypto tickers (`BTCUSDT` -> `BTC`).
const QUOTE_SUFFIXES: [&str; 5] = ["USDT", "USDC", "BUSD", "PERP", "USD"];
/// Bare tickers known to be crypto even without a quote suffix (ported).
const KNOWN_CRYPTO_BASES: [&str; 20] = [
    "BTC", "ETH", "SOL", "XRP", "BNB", "ADA", "DOGE", "AVAX", "DOT", "LINK", "TRX", "TON", "PEPE",
    "AAVE", "HYPE", "TAO", "WLD", "SUI", "NEAR", "LTC",
];
/// Words marking bullish headline text (ported keyword fallback).
const KEYWORDS_BULLISH: [&str; 19] = [
    "buy",
    "bull",
    "moon",
    "pump",
    "long",
    "call",
    "up",
    "gain",
    "strong",
    "breakout",
    "bullish",
    "rally",
    "surge",
    "upside",
    "accumulate",
    "undervalued",
    "support",
    "bottom",
    "recovery",
];
/// Words marking bearish headline text (ported keyword fallback).
const KEYWORDS_BEARISH: [&str; 19] = [
    "sell",
    "bear",
    "dump",
    "short",
    "put",
    "down",
    "loss",
    "weak",
    "crash",
    "drop",
    "bearish",
    "tank",
    "decline",
    "downside",
    "overvalued",
    "resistance",
    "top",
    "overbought",
    "bubble",
];
/// The 503 message of the missing-token error, naming the variable and
/// the free tier (the Python `MarketauxNotConfiguredError`).
pub const NOT_CONFIGURED_MESSAGE: &str = "Marketaux news is not configured: set \
JOSEPH_MARKETAUX_API_KEY (a free-tier token, about 100 requests per day, is \
available at marketaux.com)";

/// How an article list was produced; `live` and `cached` are usable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Freshness {
    /// Fetched during this call.
    Live,
    /// Served from an unexpired cache entry.
    Cached,
    /// Served from an expired cache entry.
    Stale,
    /// No entry and no budget left to fetch one.
    Unavailable,
}

impl Freshness {
    /// The note fragment of a freshness that degrades the response.
    fn note(self) -> Option<&'static str> {
        match self {
            Self::Live | Self::Cached => None,
            Self::Stale => Some("stale"),
            Self::Unavailable => Some("unavailable"),
        }
    }
}

/// Marketaux credentials and the daily request budget (the Python
/// `MarketauxConfig`; the token is never logged).
#[derive(Clone, Debug, Default)]
pub struct NewsConfig {
    /// Provider token, `None` when not configured.
    pub api_key: Option<String>,
    /// Live requests allowed per UTC day.
    pub daily_budget: i64,
}

impl NewsConfig {
    /// Reads the `JOSEPH_MARKETAUX_*` variables, the Python
    /// `MarketauxConfig.from_env`. An empty key is unconfigured; a
    /// malformed budget fails the load.
    pub fn from_env() -> Result<Self, MarketError> {
        Self::from_get(|name| std::env::var(name).ok())
    }

    /// Reads the configuration through `get`, for tests.
    pub fn from_get(get: impl Fn(&str) -> Option<String>) -> Result<Self, MarketError> {
        let api_key = get("JOSEPH_MARKETAUX_API_KEY").filter(|key| !key.is_empty());
        let daily_budget = match get("JOSEPH_MARKETAUX_DAILY_BUDGET") {
            None => DEFAULT_DAILY_BUDGET,
            Some(raw) => raw.parse::<i64>().map_err(|_| {
                MarketError::InvalidRequest(Box::leak(
                    format!(
                        "invalid literal for int() with base 10: {}",
                        crate::api::error::py_repr(&raw)
                    )
                    .into_boxed_str(),
                ))
            })?,
        };
        Ok(Self {
            api_key,
            daily_budget,
        })
    }

    /// Whether the API token is set.
    pub fn configured(&self) -> bool {
        self.api_key.as_ref().is_some_and(|key| !key.is_empty())
    }
}

/// The ordered query parameters of one live Marketaux request.
pub type NewsParams = Vec<(String, String)>;

/// One live Marketaux request: the fixed parameters plus the search
/// filters, answered with the provider's `data` rows (the Python
/// `MarketauxClient._fetch` transport).
pub trait NewsHttp: Send + Sync {
    /// Performs the `GET /v1/news/all` of `params` and returns the
    /// article rows; every provider failure is a [`MarketError`].
    fn fetch(
        &self,
        params: NewsParams,
    ) -> BoxFuture<'_, Result<Vec<serde_json::Value>, MarketError>>;
}

/// Fetches licensed news and aggregates entity sentiment (the Python
/// `MarketauxClient`).
pub struct NewsClient {
    /// Credentials and daily budget.
    config: NewsConfig,
    /// Rate-limited HTTP client for the provider origin.
    http: Arc<dyn NewsHttp>,
    /// Time source for TTL, budget days and timestamps.
    clock: Arc<dyn Clock>,
    /// Cache, budget counter and the eviction sequence.
    state: Mutex<NewsState>,
}

/// Mutable client state; never held across an await.
#[derive(Default)]
struct NewsState {
    /// Article lists per cache key with their fetch time and order.
    cache: HashMap<String, CacheEntry>,
    /// Insertion counter breaking eviction ties.
    seq: u64,
    /// UTC day of the budget counter.
    budget_day: String,
    /// Live requests already spent today.
    budget_used: i64,
}

/// One cached article list.
#[derive(Clone)]
struct CacheEntry {
    /// Fetch time, epoch milliseconds.
    fetched_ms: u64,
    /// Insertion order of the entry.
    seq: u64,
    /// The cached provider rows.
    rows: Vec<serde_json::Value>,
}

impl NewsClient {
    /// Binds configuration, transport and clock without fetching.
    pub fn new(config: NewsConfig, http: Arc<dyn NewsHttp>, clock: Arc<dyn Clock>) -> Self {
        Self {
            config,
            http,
            clock,
            state: Mutex::new(NewsState::default()),
        }
    }

    /// Loads the licensed news feed for a symbol or category (the
    /// Python `MarketauxClient.news`).
    ///
    /// # Errors
    ///
    /// Returns a 503 `VENUE_UNAVAILABLE` without an API token.
    pub async fn news(
        &self,
        symbol: Option<&str>,
        category: &str,
        limit: i64,
    ) -> Result<NewsSummary, V1Error> {
        self.require_configured()?;
        let (articles, freshness) = self.articles(symbol, category).await;
        let items: Vec<NewsItem> = articles
            .iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .map(|row| NewsItem {
                title: py_str_or(row.get("title"), ""),
                url: py_str_or(row.get("url"), ""),
                published: py_str_or(row.get("published_at"), ""),
                summary: clean_text(&py_str_or_two(
                    row.get("description"),
                    row.get("snippet"),
                    "",
                ))
                .chars()
                .take(SUMMARY_CHARS)
                .collect(),
                source: py_str_or(row.get("source"), "Marketaux"),
            })
            .collect();
        let note = freshness.note().map(|word| {
            format!("news {word}: daily news budget exhausted or provider unreachable")
        });
        Ok(NewsSummary {
            symbol: symbol.map(str::to_owned),
            category: category.to_owned(),
            count: items.len(),
            items,
            provider: SOURCE.to_owned(),
            timestamp: iso_timestamp(self.clock.now_ms()),
            note,
        })
    }

    /// Builds the news-driven sentiment verdict for one symbol (the
    /// Python `MarketauxClient.sentiment`).
    ///
    /// # Errors
    ///
    /// Returns a 503 `VENUE_UNAVAILABLE` without an API token.
    pub async fn sentiment(
        &self,
        symbol: &str,
        category: &str,
    ) -> Result<SentimentReport, V1Error> {
        self.require_configured()?;
        let (base, _) = clean_symbol(symbol);
        let (articles, freshness) = self.articles(Some(symbol), category).await;
        let mut scores: Vec<f64> = Vec::with_capacity(articles.len());
        let mut top: Vec<SentimentArticle> = Vec::with_capacity(articles.len());
        for row in &articles {
            let score = article_score(row, &base);
            scores.push(score);
            top.push(SentimentArticle {
                title: py_str_or(row.get("title"), "")
                    .chars()
                    .take(TITLE_CHARS)
                    .collect(),
                url: py_str_or(row.get("url"), ""),
                sentiment: tone(score),
                source: py_str_or(row.get("source"), "Marketaux"),
                published: py_str_or(row.get("published_at"), ""),
            });
        }
        let average = if scores.is_empty() {
            0.0
        } else {
            super::num::round_float(scores.iter().sum::<f64>() / scores.len() as f64, 3)
        };
        let note = freshness.note().map(|word| {
            format!("sentiment {word}: daily news budget exhausted or provider unreachable")
        });
        Ok(SentimentReport {
            symbol: symbol.to_uppercase(),
            sentiment_score: average,
            sentiment_label: label(average),
            posts_analyzed: scores.len(),
            bullish_count: scores
                .iter()
                .filter(|score| **score > DIRECTIONAL_EDGE)
                .count(),
            bearish_count: scores
                .iter()
                .filter(|score| **score < -DIRECTIONAL_EDGE)
                .count(),
            neutral_count: scores
                .iter()
                .filter(|score| (-DIRECTIONAL_EDGE..=DIRECTIONAL_EDGE).contains(score))
                .count(),
            top_posts: top.into_iter().take(TOP_POSTS).collect(),
            sources: vec!["Marketaux news".to_owned()],
            provider: SOURCE.to_owned(),
            timestamp: iso_timestamp(self.clock.now_ms()),
            note,
        })
    }

    /// Rejects the call when the API token is missing (the Python
    /// `_require_configured`).
    ///
    /// # Errors
    ///
    /// Always a 503 `VENUE_UNAVAILABLE`, never retryable, without a token.
    fn require_configured(&self) -> Result<(), V1Error> {
        if self.config.configured() {
            Ok(())
        } else {
            Err(V1Error::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "VENUE_UNAVAILABLE",
                NOT_CONFIGURED_MESSAGE,
                false,
            ))
        }
    }

    /// Returns the cached or freshly fetched article rows (the Python
    /// `_articles`): the budget is reserved before the live request; a
    /// spent budget serves the stale entry or nothing; a failing fetch
    /// falls back to the stale entry and only then to an empty list.
    async fn articles(
        &self,
        symbol: Option<&str>,
        category: &str,
    ) -> (Vec<serde_json::Value>, Freshness) {
        let (base, is_crypto, key) = match symbol {
            Some(symbol) => {
                let (base, is_crypto) = clean_symbol(symbol);
                let key = format!("sym:{base}");
                (base, is_crypto, key)
            }
            None => (
                String::new(),
                category == "crypto",
                format!("cat:{category}"),
            ),
        };
        let now = self.clock.now_ms();
        if let Some(rows) = self.cached_fresh(&key, now) {
            return (rows, Freshness::Cached);
        }
        if !self.reserve(now) {
            return self.stale_or_unavailable(&key);
        }
        let mut rows = self
            .http
            .fetch(query_params(&self.config, &base, is_crypto, category))
            .await
            .ok();
        // An equity lookup that came back empty may still be a coin the
        // symbol index misses: one text-search retry, budget permitting.
        if rows.as_ref().is_some_and(Vec::is_empty)
            && !base.is_empty()
            && !is_crypto
            && self.reserve(now)
        {
            rows = self
                .http
                .fetch(vec![("search".to_owned(), base.clone())])
                .await
                .ok();
        }
        let Some(rows) = rows else {
            return self.stale_or_unavailable(&key);
        };
        self.cache_put(&key, now, rows.clone());
        (rows, Freshness::Live)
    }

    /// Returns the cached rows of `key` when they are still fresh.
    fn cached_fresh(&self, key: &str, now: u64) -> Option<Vec<serde_json::Value>> {
        let state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state
            .cache
            .get(key)
            .filter(|entry| now.saturating_sub(entry.fetched_ms) < TTL_MS)
            .map(|entry| entry.rows.clone())
    }

    /// Answers the degraded pair of `key`: the cached rows as `stale`,
    /// else an empty list as `unavailable`.
    fn stale_or_unavailable(&self, key: &str) -> (Vec<serde_json::Value>, Freshness) {
        let state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        match state.cache.get(key) {
            Some(entry) => (entry.rows.clone(), Freshness::Stale),
            None => (Vec::new(), Freshness::Unavailable),
        }
    }

    /// Spends one unit of the daily budget; false when it is spent. The
    /// counter resets when the UTC date changes (ported).
    fn reserve(&self, now: u64) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        let day = iso_date(now);
        if day != state.budget_day {
            state.budget_day = day;
            state.budget_used = 0;
        }
        if self.config.daily_budget - state.budget_used <= 0 {
            return false;
        }
        state.budget_used += 1;
        true
    }

    /// Stores a fetch result, evicting the oldest entry past the cap.
    fn cache_put(&self, key: &str, now: u64, rows: Vec<serde_json::Value>) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        match state.cache.get_mut(key) {
            Some(entry) => {
                entry.fetched_ms = now;
                entry.rows = rows;
            }
            None => {
                state.seq += 1;
                let seq = state.seq;
                state.cache.insert(
                    key.to_owned(),
                    CacheEntry {
                        fetched_ms: now,
                        seq,
                        rows,
                    },
                );
            }
        }
        if state.cache.len() > CACHE_MAX_ENTRIES
            && let Some(oldest) = state
                .cache
                .iter()
                .min_by_key(|(_, entry)| (entry.fetched_ms, entry.seq))
                .map(|(key, _)| key.clone())
        {
            state.cache.remove(&oldest);
        }
    }
}

/// Reduces a raw ticker to its Marketaux query base (the Python
/// `clean_symbol`): `BTCUSDT` becomes `("BTC", true)` and `AAPL` stays
/// `("AAPL", false)`; bare tickers of known coins are crypto even
/// without a quote suffix.
pub fn clean_symbol(symbol: &str) -> (String, bool) {
    let mut base = symbol.to_uppercase().trim().to_owned();
    let mut is_crypto = false;
    for suffix in QUOTE_SUFFIXES {
        if base.ends_with(suffix) && base.chars().count() > suffix.chars().count() + 1 {
            base.truncate(base.len() - suffix.len());
            is_crypto = true;
            break;
        }
    }
    if KNOWN_CRYPTO_BASES.contains(&base.as_str()) {
        is_crypto = true;
    }
    (base, is_crypto)
}

/// Strips HTML markup and the common entities from provider text (the
/// Python `clean_text`).
pub fn clean_text(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        stripped.push_str(&rest[..open]);
        match rest[open + 1..].find('>') {
            // A tag needs at least one character between the brackets.
            Some(close) if close > 0 => rest = &rest[open + close + 2..],
            _ => {
                stripped.push('<');
                rest = &rest[open + 1..];
            }
        }
    }
    stripped.push_str(rest);
    for (entity, replacement) in [
        ("&amp;", "&"),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&nbsp;", " "),
    ] {
        stripped = stripped.replace(entity, replacement);
    }
    stripped.trim().to_owned()
}

/// Scores headline text by whole-word keyword hits (the Python
/// `keyword_score`): `(bullish - bearish) / hits` in [-1, 1]; 0.0
/// without any keyword hit. Substrings never score.
pub fn keyword_score(text: &str) -> f64 {
    let words: std::collections::BTreeSet<String> = text
        .to_lowercase()
        .split(|ch: char| !ch.is_ascii_lowercase())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    let bullish = KEYWORDS_BULLISH
        .iter()
        .filter(|word| words.contains(**word))
        .count();
    let bearish = KEYWORDS_BEARISH
        .iter()
        .filter(|word| words.contains(**word))
        .count();
    let total = bullish + bearish;
    if total == 0 {
        return 0.0;
    }
    (bullish as f64 - bearish as f64) / total as f64
}

/// Maps a mean sentiment score to its verdict label (the Python
/// `label`).
pub fn label(score: f64) -> String {
    if score > STRONG_EDGE {
        "Strongly Bullish".to_owned()
    } else if score > DIRECTIONAL_EDGE {
        "Bullish".to_owned()
    } else if score < -STRONG_EDGE {
        "Strongly Bearish".to_owned()
    } else if score < -DIRECTIONAL_EDGE {
        "Bearish".to_owned()
    } else {
        "Neutral".to_owned()
    }
}

/// Labels one article's sentiment for the report's top list (the Python
/// `tone`).
pub fn tone(score: f64) -> String {
    if score > DIRECTIONAL_EDGE {
        "bullish".to_owned()
    } else if score < -DIRECTIONAL_EDGE {
        "bearish".to_owned()
    } else {
        "neutral".to_owned()
    }
}

/// Scores one article from its entity sentiment or its text (the Python
/// `article_score`): the mean entity score whose symbol matches `base`
/// (any scored entity when `base` matches none), else the keyword score
/// of the headline and description.
pub fn article_score(row: &serde_json::Value, base: &str) -> f64 {
    let entities = row
        .get("entities")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut exact: Vec<f64> = Vec::new();
    let mut scored: Vec<f64> = Vec::new();
    for entity in entities {
        let Some(entity) = entity.as_object() else {
            continue;
        };
        let Some(score) = entity
            .get("sentiment_score")
            .filter(|score| score.is_number())
            .and_then(serde_json::Value::as_f64)
        else {
            continue;
        };
        scored.push(score);
        let symbol = match entity.get("symbol") {
            Some(value) => py_str(value).to_uppercase(),
            None => String::new(),
        };
        if base.is_empty() || symbol == base {
            exact.push(score);
        }
    }
    let chosen = if !exact.is_empty() { exact } else { scored };
    if !chosen.is_empty() {
        return chosen.iter().sum::<f64>() / chosen.len() as f64;
    }
    let title = row.get("title").map(py_str).unwrap_or_default();
    let description = row.get("description").map(py_str).unwrap_or_default();
    keyword_score(&format!("{title} {description}"))
}

/// Builds the search parameters for one article fetch (the Python
/// `_query`): crypto tickers go through `search`, equities through
/// `symbols`.
fn query(base: &str, is_crypto: bool, category: &str) -> NewsParams {
    if !base.is_empty() {
        let (key, value) = if is_crypto {
            ("search", base.to_owned())
        } else {
            ("symbols", base.to_owned())
        };
        return vec![(key.to_owned(), value)];
    }
    if category == "crypto" {
        return vec![("search".to_owned(), CRYPTO_SEARCH.to_owned())];
    }
    Vec::new()
}

/// Builds the full query of one live fetch (the Python `_fetch`): the
/// fixed defaults plus the search filters.
fn query_params(config: &NewsConfig, base: &str, is_crypto: bool, category: &str) -> NewsParams {
    let mut params = vec![
        (
            "api_token".to_owned(),
            config.api_key.clone().unwrap_or_default(),
        ),
        ("language".to_owned(), "en".to_owned()),
        ("filter_entities".to_owned(), "true".to_owned()),
        ("limit".to_owned(), ARTICLES_PER_REQUEST.to_string()),
    ];
    params.extend(query(base, is_crypto, category));
    params
}

/// The provider rows behind the news routes, shared by the live client
/// and the fixture tests through an [`RwLock`] of canned replies.
pub struct ScriptedNews {
    /// Replies served in order; the last one repeats.
    replies: RwLock<Vec<Result<Vec<serde_json::Value>, MarketError>>>,
    /// Requests recorded as parameter lists, in call order.
    pub requests: Mutex<Vec<NewsParams>>,
    /// How many replies the script holds.
    served: Mutex<usize>,
}

impl ScriptedNews {
    /// Creates a script over `replies`; an empty script fails every
    /// request as unavailable.
    pub fn new(replies: Vec<Result<Vec<serde_json::Value>, MarketError>>) -> Self {
        Self {
            replies: RwLock::new(replies),
            requests: Mutex::new(Vec::new()),
            served: Mutex::new(0),
        }
    }

    /// Returns the recorded request parameter lists.
    pub fn recorded(&self) -> Vec<NewsParams> {
        self.requests
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }
}

impl NewsHttp for ScriptedNews {
    /// Records the request and answers with the next scripted reply.
    fn fetch(
        &self,
        params: NewsParams,
    ) -> BoxFuture<'_, Result<Vec<serde_json::Value>, MarketError>> {
        Box::pin(async move {
            let index = {
                let mut served = self.served.lock().unwrap_or_else(|err| err.into_inner());
                let index = *served;
                *served += 1;
                index
            };
            self.requests
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(params.clone());
            let replies = self.replies.read().await;
            match replies.get(index.min(replies.len().saturating_sub(1))) {
                Some(reply) => reply.clone(),
                None => Err(MarketError::Unavailable),
            }
        })
    }
}

/// The live Marketaux client over `reqwest`, with the Python
/// `VenueHttp` status mapping. The provider messages never surface —
/// every failure degrades to the stale/unavailable note — so the
/// `MarketError` variants carry the distinction the budget logic needs.
pub struct MarketauxHttpLive {
    /// Shared HTTP client.
    client: reqwest::Client,
}

impl MarketauxHttpLive {
    /// Creates the client over the public Marketaux origin.
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .unwrap_or_default(),
        }
    }
}

impl Default for MarketauxHttpLive {
    /// Returns the client over the public Marketaux origin.
    fn default() -> Self {
        Self::new()
    }
}

impl NewsHttp for MarketauxHttpLive {
    /// Performs the `GET /v1/news/all` and parses its `data` rows; a
    /// 418/429 is a rate limit, everything else unsuccessful or
    /// malformed is unavailable.
    fn fetch(
        &self,
        params: NewsParams,
    ) -> BoxFuture<'_, Result<Vec<serde_json::Value>, MarketError>> {
        Box::pin(async move {
            let url = format!("{API_URL}{NEWS_PATH}");
            let response = match self.client.get(&url).query(&params).send().await {
                Ok(response) => response,
                Err(_) => return Err(MarketError::Unavailable),
            };
            let status = response.status().as_u16();
            // Binance answers 418 once an IP is banned for ignoring its 429s.
            if status == 418 || status == 429 {
                return Err(MarketError::RateLimited);
            }
            if status >= 400 {
                return Err(MarketError::Unavailable);
            }
            let payload: serde_json::Value = response
                .json()
                .await
                .map_err(|_| MarketError::Unavailable)?;
            match payload.get("data") {
                Some(serde_json::Value::Array(rows)) => Ok(rows.clone()),
                // A malformed reply degrades like a transport failure.
                _ => Err(MarketError::Unavailable),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mirrors the Python `clean_symbol` cases.
    #[test]
    fn strips_quote_suffixes() {
        assert_eq!(clean_symbol("BTCUSDT"), ("BTC".to_owned(), true));
        assert_eq!(clean_symbol("eth"), ("ETH".to_owned(), true));
        assert_eq!(clean_symbol("AAPL"), ("AAPL".to_owned(), false));
        assert_eq!(clean_symbol("USD"), ("USD".to_owned(), false));
        assert_eq!(clean_symbol(""), ("".to_owned(), false));
    }

    /// Mirrors the Python whole-word keyword scoring.
    #[test]
    fn scores_whole_words_only() {
        assert_eq!(keyword_score("supply chain recall"), 0.0);
        assert_eq!(keyword_score("strong breakout rally"), 1.0);
        assert_eq!(keyword_score("crash and bubble"), -1.0);
    }

    /// Mirrors the Python label and tone thresholds.
    #[test]
    fn maps_threshold_edges() {
        assert_eq!(label(0.3), "Strongly Bullish");
        assert_eq!(label(0.1), "Bullish");
        assert_eq!(label(0.0), "Neutral");
        assert_eq!(label(-0.1), "Bearish");
        assert_eq!(label(-0.3), "Strongly Bearish");
        assert_eq!(label(0.2), "Bullish");
        assert_eq!(label(-0.2), "Bearish");
        assert_eq!(tone(0.1), "bullish");
        assert_eq!(tone(-0.1), "bearish");
        assert_eq!(tone(0.0), "neutral");
    }

    /// Mirrors the Python HTML and entity cleanup.
    #[test]
    fn cleans_provider_markup() {
        assert_eq!(
            clean_text("<p>Apple shares rose &amp; gained.</p>"),
            "Apple shares rose & gained."
        );
        assert_eq!(clean_text("&lt;tag&gt;"), "<tag>");
        assert_eq!(clean_text("a&nbsp;b"), "a b");
        assert_eq!(clean_text("<>kept"), "<>kept");
    }

    /// Scores the queried ticker's entities, then falls back to keywords
    /// (the Python `test_sentiment_prefers_exact_entity_matches` rows).
    #[test]
    fn prefers_exact_entity_matches() {
        use serde_json::json;
        let first = json!({"entities": [
            {"symbol": "MSFT", "sentiment_score": -0.3},
            {"symbol": "AAPL", "sentiment_score": 0.6}
        ]});
        let second =
            json!({"title": "AAPL supply recall drags", "description": "", "entities": []});
        let third = json!({"title": "AAPL surge rally strong breakout", "description": ""});
        assert_eq!(article_score(&first, "AAPL"), 0.6);
        // Whole words reject "up" in "supply" and "call" in "recall".
        assert_eq!(article_score(&second, "AAPL"), 0.0);
        assert_eq!(article_score(&third, "AAPL"), 1.0);
    }

    /// Reads the token and budget override from the environment mapping.
    #[test]
    fn config_reads_token_and_budget() {
        let loaded = NewsConfig::from_get(|name| match name {
            "JOSEPH_MARKETAUX_API_KEY" => Some("mkx-token".to_owned()),
            "JOSEPH_MARKETAUX_DAILY_BUDGET" => Some("42".to_owned()),
            _ => None,
        })
        .unwrap();
        assert!(loaded.configured());
        assert_eq!(loaded.daily_budget, 42);
        let empty = NewsConfig::from_get(|name| match name {
            "JOSEPH_MARKETAUX_API_KEY" => Some(String::new()),
            _ => None,
        })
        .unwrap();
        assert!(!empty.configured());
        assert_eq!(empty.daily_budget, DEFAULT_DAILY_BUDGET);
        let malformed = NewsConfig::from_get(|name| match name {
            "JOSEPH_MARKETAUX_DAILY_BUDGET" => Some("many".to_owned()),
            _ => None,
        });
        assert!(malformed.is_err());
    }
}
