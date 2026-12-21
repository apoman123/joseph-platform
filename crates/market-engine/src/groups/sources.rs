// SPDX-License-Identifier: MIT
//! The runtime data sources of the instrument groups: the keyless
//! CoinGecko coin markets behind the top-N rule and the operator-licensed
//! S&P 500 membership file behind the index preset, ported from the Python
//! adapters `market_data/adapters/coingecko.py` and
//! `market_data/adapters/licensed_sp500.py` with their limits and
//! messages.
//!
//! Both sources are optional: a deployment without them lets the resolver
//! report the missing data itself (a 422 `MISSING_DATA`, never a silent
//! empty group).

use futures_util::future::BoxFuture;
use joseph_market_core::{Clock, MarketError};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::io::AsyncReadExt;

/// The CoinGecko API origin, as the Python adapter's `API_URL`.
pub const API_URL: &str = "https://api.coingecko.com";
/// Coins per page, the API maximum (`PER_PAGE` of the Python adapter).
const PER_PAGE: u32 = 250;
/// Pause after HTTP 429 before the next request (`BACKOFF_MS` of the
/// Python adapter).
const BACKOFF_MS: u64 = 90_000;
/// Longest licensed membership file accepted, in bytes.
const MAX_BYTES: u64 = 1_048_576;
/// Most constituents accepted from the licensed file.
const MAX_MEMBERS: usize = 550;
/// Longest name, sector or industry text accepted from the licensed file.
const MAX_TEXT: usize = 160;
/// Largest licensed market capitalization accepted, in USD.
const MAX_CAP: f64 = 1e18;
/// The membership columns the licensed file must carry.
const REQUIRED_FIELDS: [&str; 4] = ["Symbol", "Name", "Exchange", "Sector"];
/// The exchanges the licensed membership accepts, lower-cased.
const EXCHANGES: [&str; 3] = ["nasdaq", "nyse", "amex"];
/// The message of every licensed-file failure, as the Python adapter.
const LICENSED_UNAVAILABLE: &str = "licensed S&P 500 membership file is unavailable or invalid";

/// One coin market row the top-N rule ranks: the Python adapter's `Coin`
/// reduced to the two fields the group service consumes.
#[derive(Clone, Debug, PartialEq)]
pub struct Coin {
    /// Upper-case ticker, e.g. `BTC`.
    pub symbol: String,
    /// Market capitalization in USD, or None when zero, missing or
    /// malformed (the Python adapter's `_positive`).
    pub market_cap: Option<f64>,
}

/// Coin market rows the top-N rule ranks (the Python service's
/// `CoinMarkets` protocol, reduced to its one default page call).
pub trait CoinMarkets: Send + Sync {
    /// Downloads coins by market capitalization, largest first.
    fn markets(&self) -> BoxFuture<'_, Result<Vec<Coin>, MarketError>>;
}

/// Index-constituent symbols joined onto the registry (the Python
/// service's `MembershipPort[ScreenerRow]`, reduced to the symbols the
/// group service reads).
pub trait Sp500Constituents: Send + Sync {
    /// Returns the current constituent symbols in file order.
    fn members(&self) -> BoxFuture<'_, Result<Vec<String>, MarketError>>;
}

/// Keyless CoinGecko coin markets for the top-N groups, with the Python
/// adapter's rate-limit back-off: a 429 blocks further requests for
/// [`BACKOFF_MS`] instead of hammering the keyless plan.
pub struct CoinGeckoCoins {
    /// HTTP client for the CoinGecko origin.
    client: reqwest::Client,
    /// Service clock deciding the back-off.
    clock: Arc<dyn Clock>,
    /// UTC millisecond time until which requests are blocked.
    blocked_until: AtomicU64,
}

impl CoinGeckoCoins {
    /// Creates the source over the public CoinGecko API, timed by `clock`.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            client: reqwest::Client::new(),
            clock,
            blocked_until: AtomicU64::new(0),
        }
    }
}

impl CoinMarkets for CoinGeckoCoins {
    /// Downloads the first page of coins by market capitalization; a 429
    /// arms the back-off, any other failure is an unavailable source.
    fn markets(&self) -> BoxFuture<'_, Result<Vec<Coin>, MarketError>> {
        Box::pin(async move {
            if self.clock.now_ms() < self.blocked_until.load(Ordering::SeqCst) {
                return Err(MarketError::RateLimited);
            }
            let url = format!(
                "{API_URL}/api/v3/coins/markets?vs_currency=usd&order=market_cap_desc\
                 &per_page={PER_PAGE}&page=1&price_change_percentage=1h,24h,7d,30d,1y"
            );
            let response = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|_| MarketError::Unavailable)?;
            if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
                self.blocked_until
                    .store(self.clock.now_ms() + BACKOFF_MS, Ordering::SeqCst);
                return Err(MarketError::RateLimited);
            }
            if !response.status().is_success() {
                return Err(MarketError::Unavailable);
            }
            let payload: serde_json::Value = response
                .json()
                .await
                .map_err(|_| MarketError::Unavailable)?;
            parse_coin_page(&payload)
        })
    }
}

/// Parses a `coins/markets` page the way the Python adapter does: rows
/// without an `id` are skipped, symbols are upper-cased and market caps
/// are kept only when positive.
pub fn parse_coin_page(payload: &serde_json::Value) -> Result<Vec<Coin>, MarketError> {
    let Some(rows) = payload.as_array() else {
        return Err(MarketError::Unavailable);
    };
    let mut coins = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(id) = row.get("id").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        coins.push(Coin {
            symbol: row
                .get("symbol")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_uppercase(),
            market_cap: positive(row.get("market_cap")),
        });
    }
    Ok(coins)
}

/// Parses a positive amount the way the Python adapter's `_positive`
/// does: JSON numbers and numeric strings above zero, everything else
/// None.
fn positive(value: Option<&serde_json::Value>) -> Option<f64> {
    let parsed = match value? {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.parse::<f64>().ok(),
        _ => None,
    };
    parsed.filter(|cap| cap.is_finite() && *cap > 0.0)
}

/// The operator-licensed S&P 500 membership file, read on every refresh
/// like the Python `LicensedSp500`: a bounded UTF-8 CSV of constituents
/// whose only consumed field is the `Symbol`.
pub struct LicensedSp500 {
    /// Operator-configured path to a UTF-8 constituent CSV.
    path: PathBuf,
}

impl LicensedSp500 {
    /// Stores the file path for each scheduled refresh.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl Sp500Constituents for LicensedSp500 {
    /// Loads the current membership within the file size limit; any
    /// problem is the one unavailable message of the Python adapter.
    fn members(&self) -> BoxFuture<'_, Result<Vec<String>, MarketError>> {
        Box::pin(async move {
            let file = tokio::fs::File::open(&self.path)
                .await
                .map_err(|_| MarketError::Unavailable)?;
            // Python reads at most one byte past the limit, so an oversized
            // file is named without loading all of it.
            let mut data = Vec::new();
            let mut limited = file.take(MAX_BYTES + 1);
            limited
                .read_to_end(&mut data)
                .await
                .map_err(|_| MarketError::Unavailable)?;
            parse_membership(&data)
        })
    }
}

/// Parses a constituent CSV read up to one byte past the size limit the
/// way the Python adapter does: bounded size, UTF-8, the four required
/// columns without duplicates, unique valid members in file order and at
/// most [`MAX_MEMBERS`] of them.
pub fn parse_membership(data: &[u8]) -> Result<Vec<String>, MarketError> {
    if data.len() as u64 > MAX_BYTES {
        return Err(unavailable());
    }
    let text = std::str::from_utf8(data).map_err(|_| unavailable())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let records = parse_csv(text)?;
    let Some((header, rows)) = records.split_first() else {
        return Err(unavailable());
    };
    if !REQUIRED_FIELDS
        .iter()
        .all(|field| header.iter().any(|name| name == field))
    {
        return Err(unavailable());
    }
    let mut unique: Vec<&str> = header.iter().map(String::as_str).collect();
    let count = unique.len();
    unique.sort_unstable();
    unique.dedup();
    if unique.len() != count {
        return Err(unavailable());
    }
    let column = |header: &[String], name: &str| {
        header
            .iter()
            .position(|field| field == name)
            .map(|index| index + 1)
    };
    let (symbol_col, name_col, exchange_col, sector_col) = (
        column(header, "Symbol").ok_or_else(unavailable)?,
        column(header, "Name").ok_or_else(unavailable)?,
        column(header, "Exchange").ok_or_else(unavailable)?,
        column(header, "Sector").ok_or_else(unavailable)?,
    );
    let optional = |header: &[String], name: &str| column(header, name).unwrap_or(usize::MAX);
    let (industry_col, cap_col) = (
        optional(header, "Industry"),
        optional(header, "Market Cap USD"),
    );
    let mut symbols: Vec<String> = Vec::new();
    for record in rows {
        if record.is_empty() {
            continue;
        }
        let field = |index: usize| {
            record
                .get(index - 1)
                .map(String::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let symbol = field(symbol_col);
        let name = field(name_col);
        let exchange = field(exchange_col).to_lowercase();
        let sector = field(sector_col);
        let industry = field(industry_col);
        let cap_text = field(cap_col);
        let cap = if cap_text.is_empty() {
            None
        } else {
            Some(cap_text.parse::<f64>().map_err(|_| unavailable())?)
        };
        if !valid_symbol(&symbol)
            || name.is_empty()
            || !EXCHANGES.contains(&exchange.as_str())
            || sector.is_empty()
            || [
                name.chars().count(),
                sector.chars().count(),
                industry.chars().count(),
            ]
            .into_iter()
            .max()
            .is_none_or(|longest| longest > MAX_TEXT)
            || cap.is_some_and(|cap| !(cap.is_finite() && cap > 0.0 && cap < MAX_CAP))
            || symbols.contains(&symbol)
            || symbols.len() >= MAX_MEMBERS
        {
            return Err(unavailable());
        }
        symbols.push(symbol);
    }
    if symbols.is_empty() {
        return Err(unavailable());
    }
    Ok(symbols)
}

/// Returns whether `text` matches the Python adapter's `_SYMBOL`:
/// `[A-Z0-9]{1,8}(\.[A-Z0-9]{1,3})?` in full.
fn valid_symbol(text: &str) -> bool {
    let (base, suffix) = match text.split_once('.') {
        Some((base, suffix)) => (base, Some(suffix)),
        None => (text, None),
    };
    let token = |part: &str, min: usize, max: usize| {
        !part.is_empty()
            && part.len() <= max
            && (min..=max).contains(&part.len())
            && part
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    };
    token(base, 1, 8) && suffix.is_none_or(|suffix| token(suffix, 1, 3))
}

/// Parses CSV text into records with quoted fields, doubled quotes and
/// CRLF line endings, as the Python `csv.DictReader(strict=True)` reads
/// the licensed file: a quote inside an unquoted field or an unterminated
/// quote is refused, and blank lines carry no record.
fn parse_csv(text: &str) -> Result<Vec<Vec<String>>, MarketError> {
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if !started => {
                quoted = true;
                started = true;
            }
            '"' => return Err(unavailable()),
            ',' if !quoted => {
                record.push(std::mem::take(&mut field));
                started = false;
            }
            '\n' if !quoted => {
                record.push(std::mem::take(&mut field));
                started = false;
                // The record is taken even when the blank-line guard
                // drops it, so a trailing blank line cannot leak an
                // empty record into the EOF flush below.
                let line = std::mem::take(&mut record);
                if !(line.len() == 1 && line[0].is_empty()) {
                    records.push(line);
                }
            }
            '\r' if !quoted => {}
            _ => {
                field.push(ch);
                started = true;
            }
        }
    }
    if quoted {
        return Err(unavailable());
    }
    record.push(std::mem::take(&mut field));
    if !(record.len() == 1 && record[0].is_empty()) {
        records.push(record);
    }
    Ok(records)
}

/// Returns the one unavailable error of the licensed file.
fn unavailable() -> MarketError {
    MarketError::DataError(LICENSED_UNAVAILABLE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Parses a coin page keeping positive caps and skipping id-less rows.
    #[test]
    fn parses_coin_pages_like_python() {
        let payload = json!([
            { "id": "bitcoin", "symbol": "btc", "market_cap": 1_000 },
            { "id": "ether", "symbol": "eth", "market_cap": 0 },
            { "id": "doge", "symbol": null, "market_cap": -5 },
            { "symbol": "noid" },
            { "id": "text", "symbol": "t", "market_cap": "12.5" },
            "not an object"
        ]);
        let coins = parse_coin_page(&payload).unwrap();
        assert_eq!(coins.len(), 4, "every row with an id is kept");
        assert_eq!(coins[0].symbol, "BTC");
        assert_eq!(coins[0].market_cap, Some(1_000.0));
        assert_eq!(coins[1].market_cap, None, "zero caps are dropped");
        assert_eq!(coins[2].symbol, "", "missing symbols read empty");
        assert_eq!(coins[2].market_cap, None);
        assert_eq!(coins[3].market_cap, Some(12.5), "numeric strings parse");
        assert!(parse_coin_page(&json!({"no": "list"})).is_err());
    }

    /// Builds a licensed membership CSV with `rows` after the header.
    fn membership(rows: &[&str]) -> Vec<u8> {
        let mut text = String::from("Symbol,Name,Exchange,Sector,Industry,Market Cap USD\n");
        for row in rows {
            text.push_str(row);
            text.push('\n');
        }
        text.into_bytes()
    }

    /// Reads the licensed file with the Python limits and order.
    #[test]
    fn reads_licensed_membership_files() {
        let good = membership(&[
            "AAPL,Apple Inc.,Nasdaq,Technology,Computers,3.5e12",
            "BRK.B,Berkshire Hathaway,NYSE,Financials,,",
        ]);
        assert_eq!(
            parse_membership(&good).unwrap(),
            ["AAPL", "BRK.B"],
            "file order is kept"
        );
        assert!(
            parse_membership(&membership(&[])).is_err(),
            "empty membership"
        );
        assert!(
            parse_membership(&b"x".repeat(MAX_BYTES as usize + 1)).is_err(),
            "oversized files are refused"
        );
        assert!(parse_membership(&[0xff, 0xfe]).is_err(), "non-UTF-8 files");
        let mut missing = membership(&["AAPL,Apple,Nasdaq,Technology,,"]);
        let _ = missing.remove(0);
        assert!(parse_membership(&missing).is_err(), "corrupted header");
    }

    /// Refuses invalid members with the one unavailable error.
    #[test]
    fn refuses_invalid_members() {
        for row in [
            "aapl,Apple,Nasdaq,Technology,,",
            "AAPL,,Nasdaq,Technology,,",
            "AAPL,Apple,Nasdaq,,,",
            "AAPL,Apple,LSE,Technology,,",
            "TOOLONGSYMBOL1,Apple,Nasdaq,Technology,,",
            "BR.XYZW,Berkshire,NYSE,Financials,,",
            "AAPL,Apple,Nasdaq,Technology,,0",
            "AAPL,Apple,Nasdaq,Technology,,-5",
            "AAPL,Apple,Nasdaq,Technology,,not-a-number",
            "AAPL,Apple,Nasdaq,Technology,,1e19",
        ] {
            assert!(
                parse_membership(&membership(&[row])).is_err(),
                "refused: {row}"
            );
        }
        assert!(
            parse_membership(&membership(&[
                "AAPL,Apple,Nasdaq,Technology,,",
                "AAPL,Apple Again,Nasdaq,Technology,,"
            ]))
            .is_err(),
            "duplicate symbols"
        );
        let many: Vec<String> = (0..=MAX_MEMBERS)
            .map(|index| format!("C{index:03},Company,NYSE,Financials,,"))
            .collect();
        let rows: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(parse_membership(&membership(&rows)).is_err(), "551 members");
        let rows: Vec<&str> = many[..MAX_MEMBERS].iter().map(String::as_str).collect();
        assert_eq!(
            parse_membership(&membership(&rows)).unwrap().len(),
            MAX_MEMBERS
        );
        assert_eq!(
            parse_membership(&membership(&["AAPL,Apple,Nasdaq,Technology,,"])).unwrap(),
            ["AAPL"]
        );
    }

    /// Parses quoted fields, doubled quotes and CRLF endings.
    #[test]
    fn parses_csv_quoting() {
        let records = parse_csv("a,\"b,c\"\"d\",e\r\nf,g,h\r\n").unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0][1], "b,c\"d");
        assert_eq!(records[1], ["f", "g", "h"]);
        assert!(parse_csv("").unwrap().is_empty());
    }

    /// Blank lines carry no record and never corrupt the rows around
    /// them, as the Python csv reader skips them.
    #[test]
    fn skips_blank_lines() {
        let middle = parse_csv("a,b\n\nc,d\n").unwrap();
        assert_eq!(middle.len(), 2, "a blank line carries no record");
        assert_eq!(middle[1], ["c", "d"]);
        let trailing = parse_csv("a,b\n\n").unwrap();
        assert_eq!(trailing.len(), 1, "a trailing blank line carries no record");
        assert_eq!(trailing[0], ["a", "b"]);
    }
}
