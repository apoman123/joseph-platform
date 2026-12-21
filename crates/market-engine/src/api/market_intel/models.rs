// SPDX-License-Identifier: MIT
//! Response contracts of the market-intel endpoints: the Marketaux news
//! and sentiment models, the Bitcoin pulse sections and the Alpaca
//! option-chain, unusual-activity and extended-hours shapes. Field
//! declaration order is the JSON field order of the Python service.

use serde::Serialize;

/// One licensed news article (the Python `NewsItem`).
#[derive(Clone, Debug, Serialize)]
pub struct NewsItem {
    /// Headline as published.
    pub title: String,
    /// Canonical article link.
    pub url: String,
    /// Publication timestamp text from the provider.
    pub published: String,
    /// Cleaned description, at most 300 characters.
    pub summary: String,
    /// Publisher name.
    pub source: String,
}

/// The news feed for one symbol or category (the Python `NewsSummary`).
#[derive(Clone, Debug, Serialize)]
pub struct NewsSummary {
    /// Requested ticker, or null for a category feed.
    pub symbol: Option<String>,
    /// Requested category.
    pub category: String,
    /// Articles returned.
    pub count: usize,
    /// Articles in the provider's order.
    pub items: Vec<NewsItem>,
    /// Always `marketaux`.
    pub provider: String,
    /// Response time, ISO 8601 UTC.
    pub timestamp: String,
    /// Why the feed is stale or unavailable, else null.
    pub note: Option<String>,
}

/// One article behind the sentiment verdict (the Python
/// `SentimentArticle`).
#[derive(Clone, Debug, Serialize)]
pub struct SentimentArticle {
    /// Headline, at most 120 characters.
    pub title: String,
    /// Canonical article link.
    pub url: String,
    /// `bullish`, `bearish` or `neutral`.
    pub sentiment: String,
    /// Publisher name.
    pub source: String,
    /// Publication timestamp text from the provider.
    pub published: String,
}

/// The news-driven sentiment verdict for one symbol (the Python
/// `SentimentReport`).
#[derive(Clone, Debug, Serialize)]
pub struct SentimentReport {
    /// Upper-case ticker that was analyzed.
    pub symbol: String,
    /// Mean article score in [-1, 1], rounded to three decimals.
    pub sentiment_score: f64,
    /// Verdict for the score.
    pub sentiment_label: String,
    /// Articles scored (news; the ported name).
    pub posts_analyzed: usize,
    /// Articles scoring above 0.05.
    pub bullish_count: usize,
    /// Articles scoring below -0.05.
    pub bearish_count: usize,
    /// Articles within [-0.05, 0.05].
    pub neutral_count: usize,
    /// First five articles with their own sentiment.
    pub top_posts: Vec<SentimentArticle>,
    /// Provider attribution labels.
    pub sources: Vec<String>,
    /// Always `marketaux`.
    pub provider: String,
    /// Response time, ISO 8601 UTC.
    pub timestamp: String,
    /// Why the feed is stale or unavailable, else null.
    pub note: Option<String>,
}

/// The BTC quote section of the pulse (the Python `PulseQuote`).
#[derive(Clone, Debug, Serialize)]
pub struct PulseQuote {
    /// Canonical instrument id quoted.
    pub instrument_id: String,
    /// Last price as a decimal string, or null.
    pub price: Option<String>,
    /// 24h price change in percent, or null.
    pub change_24h_pct: Option<String>,
    /// 24h quote turnover (USDT as a USD proxy), or null.
    pub volume_24h_usd: Option<String>,
    /// Provenance state of the quote.
    pub feed_state: String,
    /// Data origin of the quote.
    pub source: String,
    /// Observation time, UTC epoch milliseconds.
    pub as_of_ms: u64,
    /// True when older than the staleness budget.
    pub stale: bool,
}

/// BTC and ETH shares of the total market cap (the Python
/// `PulseDominance`).
#[derive(Clone, Debug, Serialize)]
pub struct PulseDominance {
    /// BTC dominance in percent as a decimal string, or null.
    pub btc_pct: Option<String>,
    /// ETH dominance in percent as a decimal string, or null.
    pub eth_pct: Option<String>,
}

/// The total crypto market section of the pulse (the Python
/// `PulseTotalMarket`).
#[derive(Clone, Debug, Serialize)]
pub struct PulseTotalMarket {
    /// Total market capitalization in USD, or null.
    pub market_cap_usd: Option<String>,
    /// Market-cap 24h change in percent, or null.
    pub change_24h_pct: Option<String>,
    /// 24h trading volume in USD, or null.
    pub volume_24h_usd: Option<String>,
    /// Volume 24h change in percent, or null.
    pub volume_change_24h_pct: Option<String>,
    /// Number of tracked coins, or null.
    pub active_cryptocurrencies: Option<i64>,
    /// CoinGecko update time in UTC epoch milliseconds, or null.
    pub updated_at_ms: Option<u64>,
}

/// The ported risk assessment of the pulse (the Python
/// `PulseAssessment`).
#[derive(Clone, Debug, Serialize)]
pub struct PulseAssessment {
    /// Risk band; `UNKNOWN` while a metric is missing.
    pub label: String,
    /// One-paragraph reasoning a caller can quote.
    pub summary: String,
}

/// The single-call Bitcoin market pulse (the Python `BitcoinPulse`).
#[derive(Clone, Debug, Serialize)]
pub struct BitcoinPulse {
    /// Response time, UTC epoch milliseconds.
    pub as_of_ms: u64,
    /// BTC quote section, or null when the venue failed.
    pub bitcoin: Option<PulseQuote>,
    /// BTC and ETH market-cap shares, or null when CoinGecko is
    /// disabled or failed.
    pub dominance: Option<PulseDominance>,
    /// Total market-cap section, or null likewise.
    pub total_market: Option<PulseTotalMarket>,
    /// Risk band and summary.
    pub assessment: PulseAssessment,
    /// Upstream failures recorded instead of raised.
    pub errors: Vec<String>,
}

/// One option contract row of a chain (the ported
/// TradingMCP `get_options_chain` contract shape).
#[derive(Clone, Debug, Serialize)]
pub struct ContractRow {
    /// OCC contract symbol.
    pub contract_symbol: String,
    /// `call` or `put`.
    pub side: String,
    /// Strike price rounded to two decimals.
    pub strike: Option<f64>,
    /// Latest trade price rounded to two decimals.
    pub last_price: Option<f64>,
    /// Best bid rounded to two decimals, null without one.
    pub bid: Option<f64>,
    /// Best ask rounded to two decimals, null without one.
    pub ask: Option<f64>,
    /// Daily bar volume.
    pub volume: i64,
    /// Standing open interest, null when unpublished.
    pub open_interest: Option<i64>,
    /// Implied volatility rounded to four decimals.
    pub implied_volatility: Option<f64>,
    /// In-the-money flag from the underlying price.
    pub in_the_money: Option<bool>,
    /// Expiration date, or null when unknown.
    pub expiration: Option<String>,
}

/// One expiry's calls and puts of an underlying (the ported
/// `get_options_chain` result).
#[derive(Clone, Debug, Serialize)]
pub struct OptionChain {
    /// Upper-case underlying symbol.
    pub symbol: String,
    /// Underlying last price rounded to two decimals.
    pub underlying_price: Option<f64>,
    /// Change of the underlying against its previous close, in percent.
    pub underlying_change_pct: Option<f64>,
    /// The expiration the chain describes.
    pub requested_expiry: String,
    /// Every expiration the contract master list publishes.
    pub available_expiries: Vec<String>,
    /// Contracts in `calls`.
    pub call_count: usize,
    /// Contracts in `puts`.
    pub put_count: usize,
    /// Call contracts sorted by strike.
    pub calls: Vec<ContractRow>,
    /// Put contracts sorted by strike.
    pub puts: Vec<ContractRow>,
    /// Always `alpaca`.
    pub source: String,
    /// Why the contract lists are empty, else absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One ranked contract of the unusual-activity screen.
#[derive(Clone, Debug, Serialize)]
pub struct ActivityRow {
    /// OCC contract symbol.
    pub contract_symbol: String,
    /// `call` or `put`.
    pub side: String,
    /// Strike price rounded to two decimals.
    pub strike: Option<f64>,
    /// Expiration date.
    pub expiration: Option<String>,
    /// Daily bar volume.
    pub volume: i64,
    /// Standing open interest.
    pub open_interest: i64,
    /// Volume over open interest, rounded to two decimals.
    pub v_oi_ratio: f64,
    /// Latest trade price rounded to two decimals.
    pub last_price: Option<f64>,
    /// Implied volatility rounded to four decimals.
    pub implied_volatility: Option<f64>,
    /// In-the-money flag from the underlying price.
    pub in_the_money: Option<bool>,
    /// Strike distance from the underlying price, in percent.
    pub strike_vs_spot_pct: Option<f64>,
}

/// The filters of an unusual-activity screen (the ported `filter` block).
#[derive(Clone, Debug, Serialize)]
pub struct ActivityFilter {
    /// Volume floor dropping illiquid noise.
    pub min_volume: i64,
    /// Contracts returned, ratio descending.
    pub top_n: i64,
    /// Soonest expirations scanned.
    pub expiries_checked: usize,
}

/// Contracts ranked by today's volume over standing open interest (the
/// ported `get_unusual_options_activity` result).
#[derive(Clone, Debug, Serialize)]
pub struct UnusualActivity {
    /// Upper-case underlying symbol.
    pub symbol: String,
    /// Underlying last price rounded to two decimals.
    pub underlying_price: Option<f64>,
    /// The expirations whose chains were read.
    pub expiries_scanned: Vec<String>,
    /// Summed call contract volume.
    pub total_call_volume: i64,
    /// Summed put contract volume.
    pub total_put_volume: i64,
    /// Put volume over call volume, or null without call volume.
    pub put_call_volume_ratio: Option<f64>,
    /// The screen's filters.
    pub filter: ActivityFilter,
    /// The ranked contracts, ratio descending.
    pub unusual: Vec<ActivityRow>,
    /// Always `alpaca`.
    pub source: String,
}

/// The pre-market block of an extended-hours quote.
#[derive(Clone, Debug, Serialize)]
pub struct PreMarketBlock {
    /// Newest pre-market price.
    pub price: Option<f64>,
    /// Its timestamp text, e.g. `2026-12-15 21:19 UTC`.
    pub as_of_utc: Option<String>,
    /// Change against the previous close, in percent.
    pub change_vs_previous_close_pct: Option<f64>,
    /// The previous close the change compares against.
    pub reference_close: Option<f64>,
}

/// The regular-session block of an extended-hours quote.
#[derive(Clone, Debug, Serialize)]
pub struct RegularBlock {
    /// Live last during the session, the daily close afterwards.
    pub price: Option<f64>,
    /// Its timestamp text, null before the first regular print.
    pub as_of_utc: Option<String>,
    /// Change against the previous close, in percent.
    pub change_pct: Option<f64>,
}

/// The post-market block of an extended-hours quote.
#[derive(Clone, Debug, Serialize)]
pub struct PostMarketBlock {
    /// Newest post-market price.
    pub price: Option<f64>,
    /// Its timestamp text, e.g. `2026-12-15 21:19 UTC`.
    pub as_of_utc: Option<String>,
    /// Change against the regular close, in percent.
    pub change_vs_regular_close_pct: Option<f64>,
}

/// Pre-market, regular and post-market prices of a symbol (the ported
/// `get_extended_hours_price` result).
#[derive(Clone, Debug, Serialize)]
pub struct ExtendedHoursQuote {
    /// Upper-case symbol.
    pub symbol: String,
    /// Always `USD`.
    pub currency: String,
    /// Always null: the stock snapshot names no listing exchange.
    pub exchange: serde_json::Value,
    /// `PRE`, `REGULAR`, `POST` or `CLOSED`.
    pub market_state: String,
    /// Previous session close, null when unknown.
    pub previous_close: Option<f64>,
    /// Pre-market block, null when that session has no print yet.
    pub pre_market: Option<PreMarketBlock>,
    /// Regular-session block, null without a regular price.
    pub regular: Option<RegularBlock>,
    /// Post-market block, null when that session has no print yet.
    pub post_market: Option<PostMarketBlock>,
    /// Always `alpaca`.
    pub source: String,
}
