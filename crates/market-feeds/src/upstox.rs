// SPDX-License-Identifier: MIT
//! NSE NIFTY 500 overview backed by an entitled membership file and Upstox quotes.

use crate::{
    exact_decimal,
    overview::{date_at, fetch_json, metric_values},
};
use futures_util::{StreamExt, stream};
use jiff::{Span, Timestamp, civil::Date};
use joseph_market_core::{
    Clock, MarketError,
    overview::{DailyClose, Returns},
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::Number;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{io::AsyncReadExt, sync::Mutex};

const IST_MS: u64 = 19_800_000;
const QUOTE_TTL_MS: u64 = 30_000;
const MEMBERS_TTL_MS: u64 = 180_000;
const HISTORY_TTL_MS: u64 = 3_600_000;
const QUOTE_BATCH: usize = 100;
const HISTORY_BATCH: usize = 40;
const HISTORY_CONCURRENCY: usize = 5;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// NIFTY 500 prices, performance windows and provenance for one refresh.
#[derive(Clone, Debug, Serialize)]
pub struct NiftyBoard {
    /// Snapshot time in UTC epoch milliseconds.
    pub as_of_ms: u64,
    /// Number of authorized index constituents in the file.
    pub universe_count: usize,
    /// Symbols and their available data in membership-file order.
    pub rows: Vec<NiftyMember>,
    /// Whether more symbol histories remain to load under the request budget.
    pub pending: bool,
    /// Price source: `upstox`, or `yahoo` for the keyless delayed source.
    pub source: &'static str,
    /// True when prices are delayed (Yahoo); never presented as real time.
    pub delayed: bool,
    /// Where the membership and industries came from.
    pub membership: String,
}

/// Indian equity tile with an exchange-quoted price and explicit missing values.
#[derive(Clone, Debug, Serialize)]
pub struct NiftyMember {
    /// NSE trading symbol.
    pub symbol: String,
    /// Joseph instrument ID when the source can chart it (`nse:stock:...`).
    pub instrument_id: Option<String>,
    /// Issuer name from the constituent list.
    pub name: String,
    /// Industry classification from the constituent list.
    pub industry: String,
    /// Most recent quoted price in INR as an exact decimal string.
    #[serde(with = "rust_decimal::serde::str_option")]
    pub price: Option<Decimal>,
    /// Market capitalization in INR when authorized shares data is supplied.
    #[serde(with = "rust_decimal::serde::str_option")]
    pub market_cap: Option<Decimal>,
    /// Exchange observation time in UTC milliseconds.
    pub as_of_ms: Option<u64>,
    /// Period return metric IDs with percent decimal strings.
    pub returns: BTreeMap<&'static str, String>,
    /// Up to sixteen completed session closes, oldest first.
    pub spark: Vec<String>,
    /// Source reason when price or long-window history is unavailable.
    pub source_error: Option<&'static str>,
}

/// Loads a catalog authorized for hosted display and reads quotes with a
/// configured Upstox access token.
pub struct NiftyOverview {
    /// HTTP client restricted to the read-only Upstox host.
    http: reqwest::Client,
    /// Origin for the quote and history endpoints.
    origin: String,
    /// Licensed NIFTY 500 member CSV path.
    members_path: PathBuf,
    /// Secret file containing the current market data access token.
    token_path: PathBuf,
    /// Snapshot clock.
    clock: Arc<dyn Clock>,
    /// Last good board and per-symbol histories.
    state: Mutex<State>,
}

impl NiftyOverview {
    /// Creates an empty provider from a licensed `members_path`, an Upstox
    /// `token_path` and the UTC `clock`. Returns Unavailable if the HTTPS
    /// client cannot initialize. Reads both files on the first snapshot.
    pub fn new(
        members_path: PathBuf,
        token_path: PathBuf,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| MarketError::Unavailable)?;
        Ok(Self {
            http,
            origin: "https://api.upstox.com".into(),
            members_path,
            token_path,
            clock,
            state: Mutex::default(),
        })
    }

    /// Returns a cached quote snapshot or refreshes it. Recent daily data
    /// are retained across 30-second quote refreshes. On a failed global
    /// refresh, returns the upstream error for the Market cache to report.
    pub async fn snapshot(&self) -> Result<NiftyBoard, MarketError> {
        let mut state = self.state.lock().await;
        let now = self.clock.now_ms();
        if let Some(board) = state.board.as_ref()
            && now.saturating_sub(board.as_of_ms) < QUOTE_TTL_MS
        {
            return Ok(board.clone());
        }
        if now < state.resume_ms {
            return Err(MarketError::RateLimited);
        }
        match self.refresh(&mut state, now).await {
            Ok(board) => {
                state.board = Some(board.clone());
                Ok(board)
            }
            Err(err) => {
                if matches!(err, MarketError::RateLimited) {
                    state.resume_ms = now.saturating_add(60_000);
                }
                Err(err)
            }
        }
    }

    /// Refreshes entitled membership and recent prices at UTC time `now`
    /// and spends a bounded request allowance on uncached daily histories.
    async fn refresh(&self, state: &mut State, now: u64) -> Result<NiftyBoard, MarketError> {
        if state.members.is_empty() || now.saturating_sub(state.members_loaded_ms) >= MEMBERS_TTL_MS
        {
            state.members =
                members_from_csv(&read_bounded(&self.members_path, 1024 * 1024).await?)?;
            state.members_loaded_ms = now;
        }
        let token_bytes = read_bounded(&self.token_path, 16 * 1024).await?;
        let token = std::str::from_utf8(&token_bytes)
            .map_err(|_| MarketError::Unavailable)?
            .trim();
        if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(MarketError::Unavailable);
        }
        let quotes = self.quotes(token, &state.members).await?;
        let today = india_date(now)?;
        let members: HashSet<_> = state.members.iter().map(|row| row.isin.as_str()).collect();
        state.history.retain(|isin, entry| {
            members.contains(isin.as_str())
                && entry.day == today
                && now.saturating_sub(entry.loaded_ms) < HISTORY_TTL_MS
        });
        let missing: Vec<_> = state
            .members
            .iter()
            .filter(|row| quotes.contains_key(&row.isin) && !state.history.contains_key(&row.isin))
            .map(|row| row.isin.clone())
            .collect();
        let pending = missing.len() > HISTORY_BATCH;
        let mut requests = stream::iter(missing.into_iter().take(HISTORY_BATCH))
            .map(|isin| async move {
                let result = self.daily_history(token, &isin, today).await;
                (isin, result)
            })
            .buffer_unordered(HISTORY_CONCURRENCY);
        let mut throttled = false;
        while let Some((isin, result)) = requests.next().await {
            if matches!(&result, Err(MarketError::RateLimited)) {
                state.resume_ms = now.saturating_add(60_000);
                throttled = true;
                break;
            }
            state.history.insert(
                isin,
                HistoryEntry {
                    day: today,
                    loaded_ms: now,
                    rows: result.ok(),
                },
            );
        }
        drop(requests);
        let rows = state
            .members
            .iter()
            .map(|row| {
                make_tile(
                    row,
                    quotes.get(&row.isin),
                    state.history.get(&row.isin),
                    now,
                )
            })
            .collect::<Vec<_>>();
        Ok(NiftyBoard {
            as_of_ms: now,
            universe_count: rows.len(),
            rows,
            pending: pending || throttled,
            source: "upstox",
            delayed: false,
            membership: "Licensed NIFTY 500 constituent file".into(),
        })
    }

    /// Loads authenticated quote batches for the requested `members`, using
    /// the supplied market data `token` only as an authorization header.
    async fn quotes(
        &self,
        token: &str,
        members: &[MembershipRow],
    ) -> Result<HashMap<String, Quote>, MarketError> {
        let mut quotes = HashMap::new();
        for batch in members.chunks(QUOTE_BATCH) {
            let tokens = batch
                .iter()
                .map(|entry| instrument_key(&entry.isin))
                .collect::<Vec<_>>()
                .join(",");
            let response: Envelope<HashMap<String, Quote>> = fetch_json(
                self.http
                    .get(format!("{}/v2/market-quote/quotes", self.origin))
                    .bearer_auth(token)
                    .query(&[("instrument_key", tokens)]),
                MAX_RESPONSE_BYTES,
            )
            .await?;
            for quote in response.data()?.into_values() {
                if let Some(isin) = quote.instrument_token.strip_prefix("NSE_EQ|") {
                    quotes.insert(isin.to_owned(), quote);
                }
            }
        }
        if quotes.is_empty() {
            return Err(MarketError::Unavailable);
        }
        Ok(quotes)
    }

    /// Loads at least one year of daily history for NSE `isin`, bounded by
    /// the Indian exchange calendar date `today`, using the supplied `token`.
    async fn daily_history(
        &self,
        token: &str,
        isin: &str,
        today: Date,
    ) -> Result<Vec<DailyClose>, MarketError> {
        let first = today
            .checked_sub(Span::new().years(1).days(8))
            .map_err(|_| MarketError::Unavailable)?;
        let key = instrument_key(isin);
        let mut url = reqwest::Url::parse(&self.origin).map_err(|_| MarketError::Unavailable)?;
        url.path_segments_mut()
            .map_err(|_| MarketError::Unavailable)?
            .extend([
                "v3",
                "historical-candle",
                &key,
                "days",
                "1",
                &today.to_string(),
                &first.to_string(),
            ]);
        let response: Envelope<HistoryResponse> =
            fetch_json(self.http.get(url).bearer_auth(token), MAX_RESPONSE_BYTES).await?;
        let mut days = BTreeMap::new();
        for row in response.data()?.candles {
            let HistoricalRow(timestamp, _, _, _, close, _, _open_interest) = row;
            let time: Timestamp = timestamp.parse().map_err(|_| MarketError::Unavailable)?;
            let time_ms =
                u64::try_from(time.as_millisecond()).map_err(|_| MarketError::Unavailable)?;
            let session = india_date(time_ms)?;
            if session < first || session > today || days.insert(session, number(&close)?).is_some()
            {
                return Err(MarketError::Unavailable);
            }
        }
        Ok(days
            .into_iter()
            .map(|(session, close)| DailyClose { session, close })
            .collect())
    }
}

/// Market provider state for membership, per-symbol data and throttling.
#[derive(Default)]
struct State {
    /// Last successful snapshot.
    board: Option<NiftyBoard>,
    /// Current authorized constituents.
    members: Vec<MembershipRow>,
    /// Local membership load time, UTC milliseconds.
    members_loaded_ms: u64,
    /// UTC milliseconds before which upstream requests are paused.
    resume_ms: u64,
    /// Cached daily results by ISIN.
    history: HashMap<String, HistoryEntry>,
}

/// Daily history cached for one date in the exchange timezone.
struct HistoryEntry {
    /// Current exchange calendar day.
    day: Date,
    /// Load completion estimate in UTC milliseconds.
    loaded_ms: u64,
    /// Closed prices, or None when the request failed.
    rows: Option<Vec<DailyClose>>,
}

/// Official NIFTY constituent CSV fields with optional shares from an
/// authorized enrichment. Unknown CSV columns are ignored.
#[derive(Deserialize)]
struct MembershipRow {
    /// Company name.
    #[serde(rename = "Company Name")]
    name: String,
    /// Sector or industry name supplied by the membership publisher.
    #[serde(rename = "Industry")]
    industry: String,
    /// NSE ticker.
    #[serde(rename = "Symbol")]
    symbol: String,
    /// ISIN exactly as supplied by the index publisher.
    #[serde(rename = "ISIN Code")]
    isin: String,
    /// Optional number of shares outstanding, in shares.
    #[serde(rename = "Shares Outstanding", default)]
    shares: Option<String>,
}

/// Successful or failed Upstox JSON envelope with typed data.
#[derive(Deserialize)]
struct Envelope<T> {
    /// Provider status discriminator.
    status: String,
    /// Data for a successful request.
    data: Option<T>,
}

impl<T> Envelope<T> {
    /// Extracts the typed result or returns Unavailable if Upstox refuses it.
    fn data(self) -> Result<T, MarketError> {
        if self.status != "success" {
            return Err(MarketError::Unavailable);
        }
        self.data.ok_or(MarketError::Unavailable)
    }
}

/// Needed fields in an Upstox full quote.
#[derive(Deserialize)]
struct Quote {
    /// Upstox instrument token, prefixed by NSE_EQ.
    instrument_token: String,
    /// Most recent execution time as epoch milliseconds.
    last_trade_time: String,
    /// Last trade price in INR.
    last_price: Number,
    /// Venue-reported absolute change versus the prior day's close.
    net_change: Option<Number>,
}

/// Historical candle response fields.
#[derive(Deserialize)]
struct HistoryResponse {
    /// Timestamp, open, high, low, close, volume and optional open interest.
    candles: Vec<HistoricalRow>,
}

/// Timestamp and close from an Upstox candle tuple. Other positions are ignored.
#[derive(Deserialize)]
struct HistoricalRow(
    String,
    IgnoredAny,
    IgnoredAny,
    IgnoredAny,
    Number,
    IgnoredAny,
    Option<IgnoredAny>,
);

/// Reads the configured `path` with a hard limit of `limit` bytes.
async fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, MarketError> {
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| MarketError::Unavailable)?;
    let mut data = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut data)
        .await
        .map_err(|_| MarketError::Unavailable)?;
    if data.len() > limit {
        return Err(MarketError::Unavailable);
    }
    Ok(data)
}

/// Reads a licensed `data` CSV with distinct ISINs and symbol identifiers.
fn members_from_csv(data: &[u8]) -> Result<Vec<MembershipRow>, MarketError> {
    let mut seen = HashSet::new();
    let mut tickers = HashSet::new();
    let mut rows = Vec::new();
    let mut parser = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(data);
    for entry in parser.deserialize::<MembershipRow>() {
        let entry = entry.map_err(|_| MarketError::Unavailable)?;
        if entry.name.is_empty()
            || entry.symbol.is_empty()
            || entry.isin.len() != 12
            || !entry.isin.starts_with("IN")
            || !entry
                .isin
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            || !seen.insert(entry.isin.clone())
            || !tickers.insert(entry.symbol.clone())
            || rows.len() == 550
        {
            return Err(MarketError::Unavailable);
        }
        rows.push(entry);
    }
    if rows.is_empty() {
        return Err(MarketError::Unavailable);
    }
    Ok(rows)
}

/// Converts the authorized NSE `isin` to its Upstox market data key.
fn instrument_key(isin: &str) -> String {
    format!("NSE_EQ|{isin}")
}

/// Projects UTC epoch `time_ms` into the NSE calendar (UTC+05:30).
fn india_date(time_ms: u64) -> Result<Date, MarketError> {
    date_at(
        time_ms
            .checked_add(IST_MS)
            .ok_or(MarketError::Unavailable)?,
    )
}

/// Preserves the provider's JSON `raw` number within supported decimal precision.
fn number(raw: &Number) -> Result<Decimal, MarketError> {
    exact_decimal(&raw.to_string())
}

/// Derives a member's prices and returns from the latest valid `quote`,
/// optional daily `history` and licensed membership metadata. `now` is UTC
/// milliseconds used to reject invalid future exchange timestamps.
fn make_tile(
    member: &MembershipRow,
    quote: Option<&Quote>,
    history: Option<&HistoryEntry>,
    now: u64,
) -> NiftyMember {
    let mut tile = NiftyMember {
        symbol: member.symbol.clone(),
        instrument_id: None,
        name: member.name.clone(),
        industry: member.industry.clone(),
        price: None,
        market_cap: None,
        as_of_ms: None,
        returns: BTreeMap::new(),
        spark: Vec::new(),
        source_error: Some("Upstox trade quote unavailable"),
    };
    let Some(quote) = quote else { return tile };
    let Some((as_of, date)) = quote
        .last_trade_time
        .parse::<u64>()
        .ok()
        .filter(|ts| *ts > 0 && *ts <= now.saturating_add(60_000))
        .and_then(|ts| india_date(ts).ok().map(|date| (ts, date)))
    else {
        return tile;
    };
    let Ok(price) = number(&quote.last_price) else {
        return tile;
    };
    if price <= Decimal::ZERO {
        return tile;
    }
    tile.price = Some(price);
    tile.as_of_ms = Some(as_of);
    tile.market_cap = member
        .shares
        .as_deref()
        .and_then(|raw| exact_decimal(raw).ok())
        .filter(|shares| *shares > Decimal::ZERO)
        .and_then(|shares| price.checked_mul(shares));
    let rows = history.and_then(|entry| entry.rows.as_deref());
    let daily = rows.unwrap_or_default();
    let closed = &daily[..daily.partition_point(|bar| bar.session < date)];
    // Use the latest trade's exchange date even on holidays or special sessions.
    let prior = closed
        .last()
        .map(|bar| bar.close)
        .or_else(|| price.checked_sub(number(quote.net_change.as_ref()?).ok()?));
    tile.returns = metric_values(Returns::calculate(price, date, prior, closed));
    tile.spark = closed[closed.len().saturating_sub(16)..]
        .iter()
        .map(|bar| bar.close.normalize().to_string())
        .collect();
    tile.source_error = rows
        .is_none()
        .then_some("Upstox historical session data unavailable");
    tile
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, extract::Path, extract::Query, http::HeaderMap, routing::get};
    use serde_json::{Value, json};

    /// Supplies a fixed epoch clock for mocked provider calls.
    struct TestClock;

    impl Clock for TestClock {
        /// Returns the scenario's UTC milliseconds.
        fn now_ms(&self) -> u64 {
            1_716_007_200_000
        }
    }

    /// Checks the authorized quote request and returns exact INR prices.
    async fn quote_fixture(
        headers: HeaderMap,
        Query(query): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer fixture-token");
        assert_eq!(query["instrument_key"], "NSE_EQ|INE000000001");
        Json(json!({"status": "success", "data": {"NSE_EQ:EXAMPLE": {
            "instrument_token": "NSE_EQ|INE000000001", "last_price": 125.375,
            "net_change": 25.375, "last_trade_time": "1716007200000"
        }}}))
    }

    /// Checks the authenticated, encoded history route and returns reverse-order candles.
    async fn history_fixture(headers: HeaderMap, Path(parts): Path<Vec<String>>) -> Json<Value> {
        assert_eq!(headers["authorization"], "Bearer fixture-token");
        assert_eq!(parts, ["NSE_EQ|INE000000001", "2024-05-18", "2023-05-10"]);
        Json(json!({"status": "success", "data": {"candles": [
            ["2024-05-18T00:00:00+05:30", 110, 130, 100, 125.375, 200, 0],
            ["2024-05-17T00:00:00+05:30", 99, 101, 98, 100, 250, 0]
        ]}}))
    }

    /// Normalizes scoped mock Upstox HTTP responses into an INR tile.
    #[tokio::test]
    async fn reads_upstox_quote_and_daily_history_over_http() {
        let app = Router::new()
            .route("/v2/market-quote/quotes", get(quote_fixture))
            .route(
                "/v3/historical-candle/{key}/days/1/{to}/{from}",
                get(history_fixture),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut provider =
            NiftyOverview::new(PathBuf::new(), PathBuf::new(), Arc::new(TestClock)).unwrap();
        provider.origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let data = b"Company Name,Industry,Symbol,ISIN Code\nExample Ltd,Industrial,EXAMPLE,INE000000001\n";
        let members = members_from_csv(data).unwrap();
        let now = provider.clock.now_ms();
        let day = india_date(now).unwrap();
        let quotes = provider.quotes("fixture-token", &members).await.unwrap();
        let rows = provider
            .daily_history("fixture-token", &members[0].isin, day)
            .await
            .unwrap();
        let tile = make_tile(
            &members[0],
            quotes.get(&members[0].isin),
            Some(&HistoryEntry {
                day,
                loaded_ms: now,
                rows: Some(rows),
            }),
            now,
        );
        assert_eq!(tile.price, Some(Decimal::new(125375, 3)));
        assert_eq!(tile.spark, ["100"]);
        assert_eq!(tile.returns["change_1d"], "25.375");
        server.abort();
    }

    /// Rejects duplicate ISINs and parses the official CSV with optional shares.
    #[test]
    fn checks_the_licensed_membership_csv() {
        let data = b"Company Name,Industry,Symbol,Series,ISIN Code,Shares Outstanding\nExample Ltd,Industrial,EXAMPLE,EQ,INE000000001,1000\n";
        let members = members_from_csv(data).unwrap();
        assert_eq!(members[0].shares.as_deref(), Some("1000"));
        let repeated = [
            data.as_slice(),
            b"Other Ltd,Industrial,OTHER,EQ,INE000000001,1000\n",
        ]
        .concat();
        assert!(members_from_csv(&repeated).is_err());
    }

    /// Uses the exchange trade date and latest prior close for a Saturday session.
    #[test]
    fn computes_returns_for_a_special_session() {
        let data = b"Company Name,Industry,Symbol,ISIN Code,Shares Outstanding\nExample Ltd,Industrial,EXAMPLE,INE000000001,1000\n";
        let members = members_from_csv(data).unwrap();
        let date: Timestamp = "2024-05-18T10:00:00+05:30".parse().unwrap();
        let now = date.as_millisecond() as u64;
        let quote = Quote {
            instrument_token: instrument_key(&members[0].isin),
            last_trade_time: now.to_string(),
            last_price: "125.5".parse().unwrap(),
            net_change: None,
        };
        let history = HistoryEntry {
            day: "2024-05-18".parse().unwrap(),
            loaded_ms: now,
            rows: Some(vec![
                DailyClose {
                    session: "2024-05-17".parse().unwrap(),
                    close: Decimal::from(100),
                },
                DailyClose {
                    session: "2024-05-18".parse().unwrap(),
                    close: Decimal::from(110),
                },
            ]),
        };
        let tile = make_tile(&members[0], Some(&quote), Some(&history), now);
        assert_eq!(
            tile.returns.get("change_1d").map(String::as_str),
            Some("25.5")
        );
        assert_eq!(tile.market_cap, Some(Decimal::from(125_500)));
        assert_eq!(tile.spark, ["100"]);
    }
}
