// SPDX-License-Identifier: MIT
//! Delayed company fundamentals from Yahoo's `quoteSummary` module, for
//! custom indices and valuation boards: market cap and share counts (the
//! weights), valuation ratios (P/E, EV/EBITDA), growth and margins.
//!
//! **Opt-in, personal use only**, like the rest of the Yahoo source: the
//! service is constructed only inside a [`super::Yahoo`], which exists
//! only when `JOSEPH_YAHOO_ENABLED` is set. Yahoo's API terms allow
//! personal, non-commercial use only, every row is labelled delayed, and
//! the fixtures in the tests are synthetic shape samples, not Yahoo data.
//!
//! Yahoo publishes no fundamentals batch endpoint, so one request is made
//! per symbol; the shared client's session renewal, throttle and
//! four-in-flight cap apply unchanged. A per-symbol failure (an unknown
//! ticker, a board Yahoo does not answer) is that symbol's result, never
//! a batch failure; a throttle is a [`MarketError::RateLimited`] result.
//!
//! Entries are cached for about six hours with their observation time. A
//! stale entry still answers immediately while its replacement loads in
//! the background (serve-then-refresh), so a 500-instrument board never
//! blocks on Yahoo; the cache keeps at most [`FUNDAMENTALS_CACHE_MAX`]
//! symbols and evicts the least recently used.
//!
//! The field map, the hygiene rules and the implied-rate currency
//! normalization are ported semantics from the pinned OpenTern reference
//! (see `docs/migration/RIGHTS_REVIEW.md`); the code is Joseph's own.

use super::client::Client;
use super::statements;
use super::yahoo_ticker;
use crate::normalize::number_decimal;
use futures_util::future::join_all;
use joseph_contracts::Instrument;
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

/// The quoteSummary modules one fundamentals request names.
const MODULES: &str = "price,summaryDetail,defaultKeyStatistics,financialData";

/// Lifetime of one cached symbol's fundamentals.
pub(crate) const FUNDAMENTALS_TTL_MS: u64 = 6 * 3_600_000;

/// Cached symbols kept before the least recently used is evicted.
pub(crate) const FUNDAMENTALS_CACHE_MAX: usize = 2_000;

/// Row error for a symbol Yahoo's quoteSummary does not answer.
const NO_FUNDAMENTALS: MarketError = MarketError::NotFound(
    "Yahoo has no fundamentals for this symbol; it may be delisted or renamed",
);

/// Locks `mutex`, recovering the data of a panicked holder.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One symbol's delayed fundamentals. Every figure is optional: a value
/// Yahoo does not publish, publishes a zero for that it does not mean, or
/// cannot state in the listing currency stays `None` — never zero, never
/// fabricated. Growth and margins are fractions (0.12 = 12%).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fundamentals {
    /// Listing (quote) currency, such as `USD`, when Yahoo states one.
    pub currency: Option<String>,
    /// Reporting currency of the financials, when Yahoo states one.
    pub financial_currency: Option<String>,
    /// Latest delayed regular-session price, in `currency`.
    pub price: Option<Decimal>,
    /// Market capitalization, in `currency`.
    pub market_cap: Option<Decimal>,
    /// Shares outstanding.
    pub shares_outstanding: Option<Decimal>,
    /// Shares the public can trade (promoters' and locked-in holdings
    /// left out): what index weights are sized by.
    pub float_shares: Option<Decimal>,
    /// Trailing price-to-earnings ratio.
    pub trailing_pe: Option<Decimal>,
    /// Enterprise value, in `currency`.
    pub enterprise_value: Option<Decimal>,
    /// Enterprise value over EBITDA.
    pub ev_ebitda: Option<Decimal>,
    /// Earnings before interest, taxes, depreciation and amortization,
    /// converted into `currency`.
    pub ebitda: Option<Decimal>,
    /// Latest annual revenue, converted into `currency`.
    pub revenue: Option<Decimal>,
    /// Revenue growth year on year, as a fraction.
    pub revenue_growth: Option<Decimal>,
    /// Gross margin, as a fraction.
    pub gross_margin: Option<Decimal>,
    /// EBITDA margin, as a fraction.
    pub ebitda_margin: Option<Decimal>,
    /// Operating margin (EBIT over revenue), as a fraction.
    pub operating_margin: Option<Decimal>,
    /// Profit margin (net profit after tax over revenue), as a fraction.
    pub profit_margin: Option<Decimal>,
    /// Latest annual net income, converted into `currency`.
    pub net_income: Option<Decimal>,
    /// Observation time in UTC epoch milliseconds.
    pub as_of_ms: u64,
}

/// Returns `value` as a non-empty label, or None.
fn label(value: Option<&str>) -> Option<String> {
    value.map(str::to_owned).filter(|value| !value.is_empty())
}

/// Reads one Yahoo figure: the `raw` member of a `{"raw": …, "fmt": …}`
/// wrapper, or the bare number itself. Anything else is "no value".
fn raw(value: Option<&Value>) -> Option<Decimal> {
    let value = value?.get("raw").or(value)?;
    let number = value.as_number()?;
    number_decimal(number).ok()
}

/// QuoteSummary reply envelope.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummaryEnvelope {
    /// The board, or its error.
    quote_summary: SummaryBody,
}

/// The quoteSummary body.
#[derive(Deserialize)]
struct SummaryBody {
    /// One result per symbol; null for a symbol Yahoo does not answer.
    result: Option<Vec<SummaryResult>>,
}

/// One symbol's modules.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummaryResult {
    /// Price module.
    price: Option<PriceModule>,
    /// Summary detail module.
    summary_detail: Option<SummaryDetailModule>,
    /// Key statistics module.
    default_key_statistics: Option<KeyStatisticsModule>,
    /// Financial data module.
    financial_data: Option<FinancialDataModule>,
}

/// The `price` module fields used.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PriceModule {
    /// Market capitalization.
    market_cap: Option<Value>,
    /// Latest regular-session price.
    regular_market_price: Option<Value>,
    /// Listing currency.
    currency: Option<String>,
}

/// The `summaryDetail` module fields used.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummaryDetailModule {
    /// Trailing price-to-earnings ratio. Yahoo's key is `trailingPE`,
    /// which camelCase would not produce.
    #[serde(rename = "trailingPE")]
    trailing_pe: Option<Value>,
}

/// The `defaultKeyStatistics` module fields used.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyStatisticsModule {
    /// Shares outstanding.
    shares_outstanding: Option<Value>,
    /// Implied shares outstanding.
    implied_shares_outstanding: Option<Value>,
    /// Floating shares.
    float_shares: Option<Value>,
    /// Trailing price-to-earnings ratio. Yahoo's key is `trailingPE`,
    /// which camelCase would not produce.
    #[serde(rename = "trailingPE")]
    trailing_pe: Option<Value>,
    /// Enterprise value.
    enterprise_value: Option<Value>,
    /// Enterprise value over EBITDA.
    enterprise_to_ebitda: Option<Value>,
    /// Net income to common shareholders.
    net_income_to_common: Option<Value>,
}

/// The `financialData` module fields used.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinancialDataModule {
    /// Earnings before interest, taxes, depreciation and amortization.
    ebitda: Option<Value>,
    /// Latest annual revenue.
    total_revenue: Option<Value>,
    /// Revenue growth year on year.
    revenue_growth: Option<Value>,
    /// Gross margin.
    gross_margins: Option<Value>,
    /// EBITDA margin.
    ebitda_margins: Option<Value>,
    /// Operating margin.
    operating_margins: Option<Value>,
    /// Profit margin.
    profit_margins: Option<Value>,
    /// Reporting currency of the financials.
    financial_currency: Option<String>,
}

/// Parses a quoteSummary reply `body` observed at `now_ms`. Returns
/// NO_FUNDAMENTALS for a board Yahoo does not answer and Unavailable for
/// a malformed reply.
pub(crate) fn parse_summary(body: &[u8], now_ms: u64) -> Result<Fundamentals, MarketError> {
    let envelope: SummaryEnvelope =
        serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let result = envelope.quote_summary.result.and_then(|mut results| {
        if results.is_empty() {
            None
        } else {
            Some(results.swap_remove(0))
        }
    });
    let Some(result) = result else {
        return Err(NO_FUNDAMENTALS);
    };
    Ok(from_result(&result, now_ms))
}

/// Builds one symbol's fundamentals from its modules.
///
/// Statement figures arrive in the currency the company reports in
/// (Infosys reports dollars) while the market cap is in the listing's
/// (rupees). The rate Yahoo's own P/E implies — cap over P/E over net
/// income — converts the statement figures into the listing currency so
/// a board can add them up; with no ratio to go by, the converted
/// figures stay missing and the reporting currency is still reported.
///
/// The hygiene rules are ported from the reference board cleaner: Yahoo
/// reports zero for margins it does not publish (banks have no gross or
/// EBITDA margin) and ratios on near-zero earnings run to nonsense, so
/// those become "no value" — never zero.
fn from_result(result: &SummaryResult, now_ms: u64) -> Fundamentals {
    let price = result.price.as_ref();
    let detail = result.summary_detail.as_ref();
    let statistics = result.default_key_statistics.as_ref();
    let financial = result.financial_data.as_ref();
    let currency = label(price.and_then(|module| module.currency.as_deref()));
    let reported = label(financial.and_then(|module| module.financial_currency.as_deref()));

    let market_cap = price.and_then(|module| raw(module.market_cap.as_ref()));
    let last = price.and_then(|module| raw(module.regular_market_price.as_ref()));
    // Shares: outstanding, then implied, then the cap over the last price.
    let mut shares = statistics
        .and_then(|module| raw(module.shares_outstanding.as_ref()))
        .or_else(|| statistics.and_then(|module| raw(module.implied_shares_outstanding.as_ref())));
    if shares.is_none()
        && let (Some(cap), Some(last)) = (market_cap, last)
        && last > Decimal::ZERO
    {
        shares = cap.checked_div(last);
    }
    // P/E: summary detail first, key statistics as the fallback.
    let pe = detail
        .and_then(|module| raw(module.trailing_pe.as_ref()))
        .or_else(|| statistics.and_then(|module| raw(module.trailing_pe.as_ref())));

    let float = statistics.and_then(|module| raw(module.float_shares.as_ref()));
    let enterprise_value = statistics.and_then(|module| raw(module.enterprise_value.as_ref()));
    let reported_ev_ebitda =
        statistics.and_then(|module| raw(module.enterprise_to_ebitda.as_ref()));
    let net_income = statistics.and_then(|module| raw(module.net_income_to_common.as_ref()));
    let reported_ebitda = financial.and_then(|module| raw(module.ebitda.as_ref()));
    let revenue = financial.and_then(|module| raw(module.total_revenue.as_ref()));
    let growth = financial.and_then(|module| raw(module.revenue_growth.as_ref()));
    let gross_margin = financial.and_then(|module| raw(module.gross_margins.as_ref()));
    let ebitda_margin = financial.and_then(|module| raw(module.ebitda_margins.as_ref()));
    let operating_margin = financial.and_then(|module| raw(module.operating_margins.as_ref()));
    let profit_margin = financial.and_then(|module| raw(module.profit_margins.as_ref()));

    // The implied rate: one when the currencies agree or none is stated.
    let rate = if currency.is_none() || reported.is_none() || currency == reported {
        Some(Decimal::ONE)
    } else {
        match (pe, net_income, market_cap) {
            (Some(pe), Some(net), Some(cap))
                if pe > Decimal::ZERO && net > Decimal::ZERO && cap > Decimal::ZERO =>
            {
                cap.checked_div(pe).and_then(|value| value.checked_div(net))
            }
            _ => None,
        }
    };
    let (ebitda, revenue, net_income) = match rate {
        Some(rate) => (
            reported_ebitda.and_then(|value| value.checked_mul(rate)),
            revenue.and_then(|value| value.checked_mul(rate)),
            net_income.and_then(|value| value.checked_mul(rate)),
        ),
        None => (None, None, None),
    };
    // Yahoo's own EV/EBITDA mixes the two currencies; the board
    // recomputes it from the enterprise value and the converted EBITDA
    // whenever a conversion happened.
    let ev_ebitda = match rate {
        Some(rate) if rate == Decimal::ONE => reported_ev_ebitda,
        Some(rate) => match (enterprise_value, reported_ebitda) {
            (Some(value), Some(ebitda)) => ebitda
                .checked_mul(rate)
                .and_then(|ebitda| value.checked_div(ebitda)),
            _ => None,
        },
        None => None,
    };

    // The ported hygiene rules.
    let gross_margin = gross_margin.filter(|value| !value.is_zero());
    let ebitda_margin = ebitda_margin.filter(|value| !value.is_zero());
    let mut operating_margin = operating_margin;
    if operating_margin.is_some_and(|value| value.is_zero())
        && profit_margin.is_some_and(|value| value.is_zero())
    {
        // The reference cleaner drops the operating margin only when both
        // it and the profit margin read zero; the asymmetry is ported as
        // it stands.
        operating_margin = None;
    }
    let ebitda = ebitda
        .filter(|value| !value.is_zero())
        .filter(|_| ebitda_margin.is_some());
    let revenue = revenue.filter(|value| *value > Decimal::ZERO);
    let ev_ebitda =
        ev_ebitda.filter(|value| *value > Decimal::ZERO && *value <= Decimal::from(200));
    let pe = pe.filter(|value| value.abs() <= Decimal::from(1000));
    // A float above the share count — or without one to compare against —
    // is a data error.
    let float_shares = match (float, shares) {
        (Some(float), Some(shares)) if float > Decimal::ZERO => {
            match shares.checked_mul(Decimal::new(10_001, 4)) {
                Some(ceiling) if float <= ceiling => Some(float),
                _ => None,
            }
        }
        _ => None,
    };

    Fundamentals {
        currency,
        financial_currency: reported,
        price: last,
        market_cap,
        shares_outstanding: shares,
        float_shares,
        trailing_pe: pe,
        enterprise_value,
        ev_ebitda,
        ebitda,
        revenue,
        revenue_growth: growth,
        gross_margin,
        ebitda_margin,
        operating_margin,
        profit_margin,
        net_income,
        as_of_ms: now_ms,
    }
}

/// Returns deterministic synthetic fundamentals for `instrument` at
/// `now_ms`: steady, plausible numbers per symbol (the ported demo
/// pattern — a hash of the id seeds a small generator), holding the
/// margins in order and the cap equal to net income times the P/E, so
/// demos and e2e runs work without the Yahoo switch.
pub fn synthetic(instrument: &Instrument, now_ms: u64) -> Fundamentals {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in instrument.to_string().bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut next = move || {
        hash ^= hash << 13;
        hash ^= hash >> 7;
        hash ^= hash << 17;
        (hash % 10_000) as f64 / 10_000.0
    };
    let shares = 2.0e8 + next() * 3.0e9;
    let revenue = 5.0e10 + next() * 9.0e11;
    let gross_margin = 0.18 + next() * 0.40;
    let ebitda_margin = gross_margin * (0.35 + next() * 0.40);
    let operating_margin = ebitda_margin * (0.60 + next() * 0.30);
    let profit_margin = operating_margin * (0.55 + next() * 0.30);
    let pe = 12.0 + next() * 45.0;
    let net_income = revenue * profit_margin;
    let market_cap = net_income * pe;
    let ebitda = revenue * ebitda_margin;
    let enterprise_value = market_cap * (0.9 + next() * 0.3);
    let ev_ebitda = enterprise_value / ebitda;
    Fundamentals {
        currency: Some("USD".to_owned()),
        financial_currency: None,
        price: Some(decimal(market_cap / shares)),
        market_cap: Some(decimal(market_cap)),
        shares_outstanding: Some(decimal(shares)),
        float_shares: Some(decimal(shares * (0.3 + next() * 0.65))),
        trailing_pe: Some(decimal(pe)),
        enterprise_value: Some(decimal(enterprise_value)),
        ev_ebitda: Some(decimal(ev_ebitda)),
        ebitda: Some(decimal(ebitda)),
        revenue: Some(decimal(revenue)),
        revenue_growth: Some(decimal(-0.05 + next() * 0.30)),
        gross_margin: Some(decimal(gross_margin)),
        ebitda_margin: Some(decimal(ebitda_margin)),
        operating_margin: Some(decimal(operating_margin)),
        profit_margin: Some(decimal(profit_margin)),
        net_income: Some(decimal(net_income)),
        as_of_ms: now_ms,
    }
}

/// Converts a generated float through its shortest round-trip text.
fn decimal(value: f64) -> Decimal {
    Decimal::from_str(&format!("{value}")).unwrap_or_default()
}

/// One cached symbol's fundamentals and bookkeeping.
#[derive(Default)]
pub(crate) struct Entry {
    /// The fundamentals as fetched.
    pub fundamentals: Fundamentals,
    /// When they were loaded, UTC epoch milliseconds.
    pub loaded_ms: u64,
    /// Last-use stamp for the least-recently-used eviction.
    pub used: u64,
    /// Whether a background replacement is in flight.
    pub refreshing: bool,
}

/// The fundamentals cache: bounded and least-recently-used.
#[derive(Default)]
pub(crate) struct Cache {
    /// Entries by instrument.
    pub entries: HashMap<Instrument, Entry>,
    /// Last-use stamp counter.
    pub seq: u64,
}

/// Records `fundamentals` for `instrument` at `now_ms`, evicting the
/// least recently used entry beyond the cache bound.
pub(crate) fn store(
    cache: &mut Cache,
    instrument: &Instrument,
    fundamentals: Fundamentals,
    now_ms: u64,
) {
    cache.seq = cache.seq.saturating_add(1);
    match cache.entries.get_mut(instrument) {
        Some(entry) => {
            entry.fundamentals = fundamentals;
            entry.loaded_ms = now_ms;
            entry.used = cache.seq;
        }
        None => {
            cache.entries.insert(
                instrument.clone(),
                Entry {
                    fundamentals,
                    loaded_ms: now_ms,
                    used: cache.seq,
                    refreshing: false,
                },
            );
            while cache.entries.len() > FUNDAMENTALS_CACHE_MAX {
                let before = cache.entries.len();
                let Some(victim) = cache
                    .entries
                    .iter()
                    .filter(|(_, entry)| !entry.refreshing)
                    .min_by_key(|(_, entry)| entry.used)
                    .map(|(instrument, _)| instrument.clone())
                else {
                    break;
                };
                cache.entries.remove(&victim);
                if cache.entries.len() == before {
                    break;
                }
            }
        }
    }
}

/// Reads quoteSummary for `ticker` over `client`, observed at `now_ms`.
async fn fetch_quote_summary(
    client: &Client,
    ticker: &str,
    now_ms: u64,
) -> Result<Fundamentals, MarketError> {
    let path = format!("/v10/finance/quoteSummary/{}", super::encode(ticker));
    let body = client
        .get(&path, &[("modules", MODULES.to_owned())], true)
        .await?;
    parse_summary(&body, now_ms)
}

/// Yahoo's delayed fundamentals board over the shared client.
pub struct YahooFundamentals {
    /// Yahoo client shared with the charts and overview boards.
    client: Arc<Client>,
    /// UTC clock of the cache and the throttle.
    clock: Arc<dyn Clock>,
    /// The bounded cache, shared with background refreshes.
    cache: Arc<Mutex<Cache>>,
    /// The statement-history cache, keyed by (instrument, id, period).
    statement_cache: Arc<Mutex<statements::StatementCache>>,
}

impl YahooFundamentals {
    /// Builds the service over `client`, timed by `clock`.
    pub(crate) fn new(client: Arc<Client>, clock: Arc<dyn Clock>) -> Self {
        Self {
            client,
            clock,
            cache: Arc::new(Mutex::new(Cache::default())),
            statement_cache: Arc::new(Mutex::new(statements::StatementCache::default())),
        }
    }

    /// Returns one result per requested instrument, in the order asked:
    /// the cached fundamentals when they are known, the per-symbol
    /// transport or parse error otherwise. A stale entry still answers
    /// while its replacement loads in the background. Instruments Yahoo
    /// does not serve fail with InvalidRequest; a throttle fails with
    /// RateLimited. Parallelism inherits the client's four-in-flight cap.
    pub async fn fundamentals(
        &self,
        instruments: &[Instrument],
    ) -> HashMap<Instrument, Result<Fundamentals, MarketError>> {
        let now_ms = self.clock.now_ms();
        let mut out: HashMap<Instrument, Result<Fundamentals, MarketError>> = HashMap::new();
        let mut stale: Vec<(Instrument, String)> = Vec::new();
        let mut missing: Vec<(Instrument, String)> = Vec::new();
        let mut seen = HashSet::new();
        {
            let mut cache = lock(&self.cache);
            for instrument in instruments {
                if !seen.insert(instrument.clone()) {
                    continue;
                }
                let ticker = match yahoo_ticker(instrument) {
                    Ok(ticker) => ticker,
                    Err(err) => {
                        out.insert(instrument.clone(), Err(err));
                        continue;
                    }
                };
                cache.seq = cache.seq.saturating_add(1);
                let seq = cache.seq;
                match cache.entries.get_mut(instrument) {
                    Some(entry) => {
                        entry.used = seq;
                        out.insert(instrument.clone(), Ok(entry.fundamentals.clone()));
                        if now_ms.saturating_sub(entry.loaded_ms) >= FUNDAMENTALS_TTL_MS
                            && !entry.refreshing
                        {
                            entry.refreshing = true;
                            stale.push((instrument.clone(), ticker));
                        }
                    }
                    None => missing.push((instrument.clone(), ticker)),
                }
            }
        }
        // Serve-then-refresh: a stale entry answers now while its
        // replacement loads behind it.
        for (instrument, ticker) in stale {
            self.spawn_refresh(instrument, ticker);
        }
        let fetched = join_all(missing.iter().map(|(instrument, ticker)| {
            let instrument = instrument.clone();
            let ticker = ticker.clone();
            async move {
                let result = self.fetch(&instrument, &ticker, now_ms).await;
                (instrument, result)
            }
        }))
        .await;
        for (instrument, result) in fetched {
            out.insert(instrument, result);
        }
        out
    }

    /// Returns one result per requested instrument of the
    /// `request.financial` period history for `financial_id` and
    /// `period` (`FQ`, `FY` or `TTM`): `(effective_ms, value)` points
    /// stepped by publication time, cached separately from the summary
    /// board. Unknown ids and invalid periods fail per symbol with
    /// InvalidRequest; a feed gap is an empty point list, never a
    /// fabricated value.
    pub async fn statement_history(
        &self,
        instruments: &[Instrument],
        financial_id: &str,
        period: &str,
    ) -> HashMap<Instrument, Result<Vec<(i64, f64)>, MarketError>> {
        let now_ms = self.clock.now_ms();
        let mut out: HashMap<Instrument, Result<Vec<(i64, f64)>, MarketError>> = HashMap::new();
        let Some(spec) = statements::spec_for(financial_id) else {
            for instrument in instruments {
                out.insert(
                    instrument.clone(),
                    Err(MarketError::InvalidRequest("unknown financial id")),
                );
            }
            return out;
        };
        if !matches!(period, "FQ" | "FY" | "TTM") || spec.kind == "snapshot" {
            for instrument in instruments {
                out.insert(
                    instrument.clone(),
                    Err(MarketError::InvalidRequest(
                        "period is not served for this financial id",
                    )),
                );
            }
            return out;
        }
        let kinds = statements::kinds_for(spec);
        let mut missing: Vec<(Instrument, String)> = Vec::new();
        {
            let mut cache = lock(&self.statement_cache);
            for instrument in instruments {
                let key = (
                    instrument.to_string(),
                    financial_id.to_owned(),
                    period.to_owned(),
                );
                let fresh = cache.entries.get(&key).is_some_and(|entry| {
                    entry.version == statements::STATEMENT_HISTORY_VERSION
                        && now_ms.saturating_sub(entry.loaded_ms)
                            < statements::STATEMENT_HISTORY_TTL_MS
                });
                if fresh {
                    cache.seq = cache.seq.saturating_add(1);
                    let seq = cache.seq;
                    let points = cache
                        .entries
                        .get_mut(&key)
                        .map(|entry| {
                            entry.used = seq;
                            entry.points.clone()
                        })
                        .unwrap_or_default();
                    out.insert(instrument.clone(), Ok(points));
                    continue;
                }
                let Ok(ticker) = yahoo_ticker(instrument) else {
                    out.insert(
                        instrument.clone(),
                        Err(MarketError::InvalidRequest(
                            "Yahoo has no ticker for this instrument",
                        )),
                    );
                    continue;
                };
                missing.push((instrument.clone(), ticker));
            }
        }
        let fetched = join_all(missing.iter().map(|(instrument, ticker)| {
            let instrument = instrument.clone();
            let ticker = ticker.clone();
            async move {
                let result = self
                    .fetch_statement_history(&ticker, kinds, &spec, financial_id, period)
                    .await;
                (instrument, result)
            }
        }))
        .await;
        for (instrument, result) in fetched {
            if let Ok(points) = &result {
                let key = (
                    instrument.to_string(),
                    financial_id.to_owned(),
                    period.to_owned(),
                );
                statements::store_statement(
                    &mut lock(&self.statement_cache),
                    key,
                    points.clone(),
                    now_ms,
                );
            }
            out.insert(instrument, result);
        }
        out
    }

    /// Fetches one symbol's statement history and steps it into points.
    async fn fetch_statement_history(
        &self,
        ticker: &str,
        kinds: &[&str],
        spec: &statements::StatementSpec,
        financial_id: &str,
        period: &str,
    ) -> Result<Vec<(i64, f64)>, MarketError> {
        let modules = statements::modules_for(kinds);
        let path = format!("/v10/finance/quoteSummary/{}", super::encode(ticker));
        let body = self
            .client
            .get(&path, &[("modules", modules)], true)
            .await?;
        let history = statements::parse_statement_history(&body, kinds)?;
        let _ = financial_id;
        Ok(statements::points_for(
            &history,
            period,
            if spec.kind.is_empty() { "" } else { spec.kind },
            if spec.kind.is_empty() {
                spec.derived
            } else {
                spec.field
            },
        ))
    }

    /// Fetches one symbol's fundamentals and records them on success.
    async fn fetch(
        &self,
        instrument: &Instrument,
        ticker: &str,
        now_ms: u64,
    ) -> Result<Fundamentals, MarketError> {
        let result = fetch_quote_summary(&self.client, ticker, now_ms).await;
        if let Ok(fundamentals) = &result {
            store(
                &mut lock(&self.cache),
                instrument,
                fundamentals.clone(),
                now_ms,
            );
        }
        result
    }

    /// Spawns the background replacement of one stale entry.
    fn spawn_refresh(&self, instrument: Instrument, ticker: String) {
        let client = Arc::clone(&self.client);
        let clock = Arc::clone(&self.clock);
        let cache = Arc::clone(&self.cache);
        tokio::spawn(async move {
            let now_ms = clock.now_ms();
            let result = fetch_quote_summary(&client, &ticker, now_ms).await;
            let mut cache = lock(&cache);
            if let Ok(fundamentals) = result {
                store(&mut cache, &instrument, fundamentals, now_ms);
            }
            if let Some(entry) = cache.entries.get_mut(&instrument) {
                entry.refreshing = false;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the synthetic demo numbers: steady per symbol, the margins
    /// in order, the cap equal to the net income times the P/E and the
    /// ratios inside the hygiene bounds.
    #[test]
    fn synthetic_fundamentals_hold_together() {
        let aapl: Instrument = "nasdaq:stock:AAPL".parse().unwrap();
        let reliance: Instrument = "nse:stock:RELIANCE".parse().unwrap();
        let first = synthetic(&aapl, 1_795_277_530_000);
        assert_eq!(first, synthetic(&aapl, 1_795_277_530_000));
        assert_ne!(
            first.market_cap,
            synthetic(&reliance, 1_795_277_530_000).market_cap
        );
        assert_eq!(first.as_of_ms, 1_795_277_530_000);
        assert_eq!(first.currency.as_deref(), Some("USD"));
        assert!(first.gross_margin.unwrap() > first.ebitda_margin.unwrap());
        assert!(first.ebitda_margin.unwrap() > first.operating_margin.unwrap());
        assert!(first.operating_margin.unwrap() > first.profit_margin.unwrap());
        assert!(first.float_shares.unwrap() < first.shares_outstanding.unwrap());
        let cap = first.market_cap.unwrap();
        let net = first.net_income.unwrap();
        let pe = first.trailing_pe.unwrap();
        assert!((cap / net - pe).abs() < Decimal::from_str("0.000001").unwrap());
        let ev_ebitda = first.ev_ebitda.unwrap();
        assert!(ev_ebitda > Decimal::ZERO && ev_ebitda <= Decimal::from(200));
        assert!(pe > Decimal::ZERO && pe.abs() <= Decimal::from(1000));
    }

    /// Keeps the cache bounded and evicts the least recently used entry.
    #[test]
    fn cache_evicts_the_least_recently_used() {
        let mut cache = Cache::default();
        for index in 0..=FUNDAMENTALS_CACHE_MAX {
            let instrument: Instrument = format!("nasdaq:stock:SYM{index}").parse().unwrap();
            store(
                &mut cache,
                &instrument,
                Fundamentals {
                    as_of_ms: index as u64,
                    ..Fundamentals::default()
                },
                index as u64,
            );
        }
        assert_eq!(cache.entries.len(), FUNDAMENTALS_CACHE_MAX);
        let oldest: Instrument = "nasdaq:stock:SYM0".parse().unwrap();
        let newest: Instrument = format!("nasdaq:stock:SYM{FUNDAMENTALS_CACHE_MAX}")
            .parse()
            .unwrap();
        assert!(!cache.entries.contains_key(&oldest));
        assert!(cache.entries.contains_key(&newest));
    }
}
