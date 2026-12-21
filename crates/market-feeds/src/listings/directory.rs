// SPDX-License-Identifier: MIT
//! US exchange listings from the Nasdaq Trader symbol directory, as the
//! Python service's `alpaca/directory.py` parses them: the pipe-separated
//! `nasdaqlisted.txt` and `otherlisted.txt` files list the US stocks and
//! ETFs; the Nasdaq rows serve the `nasdaq` venue and the exchange-coded
//! rows serve `nyse` (codes N, P and A) and `cboe` (code Z). Test issues,
//! preferreds, units, warrants and rights, and the listings on IEX, NYSE
//! Texas and TXSE drop because their Alpaca form is unverified; class
//! shares keep a dot (`BRK.B`, Python `alpaca_symbol`). The listings are
//! USD-quoted `TRADING` stocks or ETFs on the XNYS calendar with the Reg
//! NMS Rule 612 tick ladder and the listing exchange, and the three
//! venues share one directory cache of six hours (Python
//! `AlpacaSource.listings`).

use super::{Body, TickStep, VenueListing};
use crate::http;
use futures_util::future::{BoxFuture, try_join};
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::Mutex;

/// Origin of the Nasdaq Trader symbol directory (Python `SYMDIR_URL`).
pub const DEFAULT_ORIGIN: &str = "https://www.nasdaqtrader.com";
/// Path of the Nasdaq listing file (Python `NASDAQ_LISTED`).
pub const NASDAQ_LISTED: &str = "/dynamic/SymDir/nasdaqlisted.txt";
/// Path of the other-exchanges listing file (Python `OTHER_LISTED`).
pub const OTHER_LISTED: &str = "/dynamic/SymDir/otherlisted.txt";
/// Lifetime of the cached directory, as Python's `AlpacaSource` caches it.
const CACHE_TTL_MS: u64 = 6 * 3_600_000;
/// Session calendar of the three US venues (Python `calendar_code`).
const CALENDAR: &str = "XNYS";
/// Provenance of the directory listings (Python `_instrument`).
const SOURCE: &str = "nasdaqtrader.symdir";

/// Returns the venue and listing exchange of an `otherlisted.txt`
/// exchange `code` (Python `_EXCHANGES`): the NYSE family (N, P and A)
/// and Cboe BZX (Z). The IEX, NYSE Texas and TXSE codes return None and
/// their rows drop.
fn exchange(code: &str) -> Option<(Venue, &'static str)> {
    match code {
        "N" => Some((Venue::Nyse, "NYSE")),
        "P" => Some((Venue::Nyse, "NYSE Arca")),
        "A" => Some((Venue::Nyse, "NYSE American")),
        "Z" => Some((Venue::Cboe, "Cboe BZX")),
        _ => None,
    }
}

/// Symbols whose listing is always a bond ETF (Python `BOND_ETFS`).
const BOND_ETFS: [&str; 17] = [
    "TLT", "IEF", "SHY", "AGG", "BND", "LQD", "HYG", "TIP", "GOVT", "MBB", "EMB", "VCIT", "VCSH",
    "BIL", "SGOV", "JNK", "MUB",
];

/// Returns the Reg NMS Rule 612 tick ladder: 0.0001 below $1, else 0.01
/// (Python `TICK_LADDER`).
fn tick_ladder() -> Vec<TickStep> {
    vec![
        TickStep {
            min_price: Decimal::ZERO,
            tick_size: Decimal::new(1, 4),
        },
        TickStep {
            min_price: Decimal::ONE,
            tick_size: Decimal::new(1, 2),
        },
    ]
}

/// Returns the directory symbol `raw` in Joseph and Alpaca form (Python
/// `alpaca_symbol`): trimmed, upper case, hyphens as dots. Returns None
/// for symbols outside `^[A-Z]{1,5}(\.[A-Z])?$` and for the units,
/// warrants and rights of the `U`, `W` and `R` class suffixes, whose
/// Alpaca form is unverified.
pub fn symbol(raw: &str) -> Option<String> {
    let symbol = raw.trim().to_uppercase().replace('-', ".");
    if !matches_pattern(&symbol) {
        return None;
    }
    if symbol.contains('.') && matches!(symbol.chars().next_back(), Some('U' | 'W' | 'R')) {
        return None;
    }
    Some(symbol)
}

/// Returns whether `text` is one to five ASCII upper-case letters, the
/// `[A-Z]{1,5}` of Python's `_SYMBOL`.
fn letters(text: &str) -> bool {
    (1..=5).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// Returns whether `symbol` matches Python's `_SYMBOL`
/// (`^[A-Z]{1,5}(\.[A-Z])?$`): base letters with at most one class dot.
fn matches_pattern(symbol: &str) -> bool {
    match symbol.split_once('.') {
        None => letters(symbol),
        Some((base, class)) => {
            letters(base) && class.len() == 1 && class.bytes().all(|byte| byte.is_ascii_uppercase())
        }
    }
}

/// Returns whether `name` carries `word` as a whole word, ignoring case
/// (Python `re.search(r"\b(bond|treasury)\b", name, re.IGNORECASE)`): a
/// word character is a letter, a digit or an underscore, as Python's
/// `\b` treats them.
fn contains_word(name: &str, word: &str) -> bool {
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let word: Vec<char> = word.to_lowercase().chars().collect();
    if word.is_empty() || name.len() < word.len() {
        return false;
    }
    (0..=name.len() - word.len()).any(|start| {
        name[start..start + word.len()] == word[..]
            && start
                .checked_sub(1)
                .and_then(|index| name.get(index))
                .is_none_or(|ch| !is_word_char(*ch))
            && name
                .get(start + word.len())
                .is_none_or(|ch| !is_word_char(*ch))
    })
}

/// Returns whether `ch` is a word character: a letter, a digit or an
/// underscore.
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Returns the asset class of a US listing (Python `bond_class`): BOND
/// for the known bond ETFs and for ETFs whose name carries `bond` or
/// `treasury` as a whole word, else EQUITY.
pub fn bond_class(symbol: &str, name: &str, etf: bool) -> &'static str {
    if BOND_ETFS.contains(&symbol)
        || (etf && (contains_word(name, "bond") || contains_word(name, "treasury")))
    {
        "BOND"
    } else {
        "EQUITY"
    }
}

/// Parses a pipe-separated directory file into rows of header-keyed
/// columns (Python `_rows`): blank lines and the `File Creation Time`
/// footer drop, and a row shorter than the header leaves its missing
/// columns out, which the lookups read as empty. Python's `splitlines`
/// and Rust's `lines` agree on the ASCII directory files.
fn rows(text: &str) -> Vec<Vec<(String, String)>> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let Some(header) = lines.first() else {
        return Vec::new();
    };
    let header: Vec<&str> = header.split('|').collect();
    lines[1..]
        .iter()
        .filter(|line| !line.starts_with("File Creation Time"))
        .map(|line| {
            header
                .iter()
                .zip(line.split('|'))
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect()
        })
        .collect()
}

/// Returns the value of column `name` of `row`, or the empty string
/// when the row lacks the column (Python `row.get(name, "")`; of
/// duplicate headers the last wins, as a dict does).
fn column<'a>(row: &'a [(String, String)], name: &str) -> &'a str {
    row.iter()
        .rev()
        .find(|(key, _)| key == name)
        .map_or("", |(_, value)| value.as_str())
}

/// Builds one US listing body (Python `_instrument`): a stock or ETF in
/// USD on the XNYS calendar, TRADING, with the Reg NMS tick ladder and
/// the listing exchange, named by the directory's security name.
fn instrument(
    venue: Venue,
    symbol: String,
    name: &str,
    etf: bool,
    exchange: &str,
    now_ms: u64,
) -> Value {
    let asset_class = bond_class(&symbol, name, etf);
    Body {
        venue,
        market_type: if etf {
            MarketType::Etf
        } else {
            MarketType::Stock
        },
        venue_market_id: symbol.clone(),
        canonical_base: symbol.clone(),
        quote: "USD".into(),
        settlement: "USD".into(),
        display_symbol: symbol,
        tick_size: Decimal::new(1, 2),
        lot_size: Decimal::ONE,
        min_qty: Decimal::ONE,
        max_qty: None,
        min_notional: None,
        contract_multiplier: Decimal::ONE,
        linear: true,
        status: "TRADING",
        funding_interval_hours: None,
        max_leverage: None,
        asset_class,
        source: SOURCE,
        as_of_ms: now_ms,
        name: (!name.trim().is_empty()).then(|| name.trim().to_owned()),
        calendar: CALENDAR,
        listing_exchange: Some(exchange.to_owned()),
        tick_ladder: tick_ladder(),
    }
    .into_value()
}

/// Builds the Nasdaq, NYSE-group and Cboe BZX listings from the two
/// directory files (Python `parse_directory`): `nasdaqlisted.txt` rows
/// serve Nasdaq; `otherlisted.txt` rows serve the exchange-coded NYSE
/// family and Cboe BZX, in file order. Test issues, symbols without a
/// verified Alpaca form and un-served exchanges drop; every venue keeps
/// an entry even when empty.
pub fn parse_directory(
    nasdaq_text: &str,
    other_text: &str,
    now_ms: u64,
) -> HashMap<Venue, Vec<Value>> {
    let mut out: HashMap<Venue, Vec<Value>> = [Venue::Nasdaq, Venue::Nyse, Venue::Cboe]
        .into_iter()
        .map(|venue| (venue, Vec::new()))
        .collect();
    for row in rows(nasdaq_text) {
        let Some(symbol) = symbol(column(&row, "Symbol")) else {
            continue;
        };
        if column(&row, "Test Issue") != "N" {
            continue;
        }
        listings_mut(&mut out, Venue::Nasdaq).push(instrument(
            Venue::Nasdaq,
            symbol,
            column(&row, "Security Name"),
            column(&row, "ETF") == "Y",
            "Nasdaq",
            now_ms,
        ));
    }
    for row in rows(other_text) {
        let Some((venue, exchange)) = exchange(column(&row, "Exchange")) else {
            continue;
        };
        let Some(symbol) = symbol(column(&row, "ACT Symbol")) else {
            continue;
        };
        if column(&row, "Test Issue") != "N" {
            continue;
        }
        listings_mut(&mut out, venue).push(instrument(
            venue,
            symbol,
            column(&row, "Security Name"),
            column(&row, "ETF") == "Y",
            exchange,
            now_ms,
        ));
    }
    out
}

/// Returns the mutable listing of `venue`, which `parse_directory`
/// seeds empty for all three venues.
fn listings_mut(out: &mut HashMap<Venue, Vec<Value>>, venue: Venue) -> &mut Vec<Value> {
    out.get_mut(&venue)
        .expect("parse_directory seeds an entry per venue")
}

/// Fetches the directory file `url` as text: non-2xx replies and invalid
/// UTF-8 return Unavailable, as Python's `get_text` does.
async fn fetch_text(client: &reqwest::Client, url: &str) -> Result<String, MarketError> {
    let reply = http::send(client.get(url), super::MAX_LISTING_BYTES).await?;
    if !(200..300).contains(&reply.status) {
        return Err(MarketError::Unavailable);
    }
    String::from_utf8(reply.body).map_err(|_| MarketError::Unavailable)
}

/// The cached directory: its fetch time and the parsed listings of the
/// three US venues.
type Cached = (u64, HashMap<Venue, Vec<Value>>);

/// The symbol directory shared by the three US listings: fetches both
/// files once per six hours under one lock and serves every venue's
/// listings from the cache, as Python's `AlpacaSource` does.
pub struct DirectoryCache {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// Directory origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
    /// Fetch time and parsed listings while fresh.
    state: Mutex<Option<Cached>>,
}

impl DirectoryCache {
    /// Builds the cache fetching the directory from `origin`, stamping
    /// fetch times with `clock`. Returns Unavailable when the HTTP
    /// client cannot initialize.
    pub fn new(origin: &str, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            client: http::client()?,
            origin: origin.to_owned(),
            clock,
            state: Mutex::new(None),
        })
    }

    /// Returns the listings of `venue`, fetching and parsing both files
    /// when the cache is older than six hours (Python
    /// `AlpacaSource.listings`). The cached listings keep the fetch time
    /// of the fetch that produced them.
    pub async fn listings(&self, venue: Venue) -> Result<Vec<Value>, MarketError> {
        let mut state = self.state.lock().await;
        let now_ms = self.clock.now_ms();
        let stale = state
            .as_ref()
            .is_none_or(|(fetched_at, _)| now_ms.saturating_sub(*fetched_at) > CACHE_TTL_MS);
        if stale {
            let (nasdaq, other) = try_join(
                fetch_text(&self.client, &format!("{}{NASDAQ_LISTED}", self.origin)),
                fetch_text(&self.client, &format!("{}{OTHER_LISTED}", self.origin)),
            )
            .await?;
            *state = Some((now_ms, parse_directory(&nasdaq, &other, now_ms)));
        }
        let listings = state
            .as_ref()
            .and_then(|(_, directory)| directory.get(&venue))
            .cloned()
            .unwrap_or_default();
        Ok(listings)
    }
}

/// Lists one US exchange venue (`nasdaq`, `nyse` or `cboe`) from the
/// shared symbol directory, as Python builds one `AlpacaAdapter` per
/// venue over the shared `AlpacaSource`.
pub struct DirectoryListing {
    /// Shared directory cache.
    directory: Arc<DirectoryCache>,
    /// Venue served.
    venue: Venue,
}

impl DirectoryListing {
    /// Builds the listing of `venue` over the shared `directory` cache.
    pub fn new(directory: Arc<DirectoryCache>, venue: Venue) -> Self {
        Self { directory, venue }
    }
}

impl VenueListing for DirectoryListing {
    /// Returns the venue served.
    fn venue(&self) -> Venue {
        self.venue
    }

    /// Returns the venue's listings, fetching the directory when stale.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        let directory = self.directory.clone();
        let venue = self.venue;
        Box::pin(async move { directory.listings(venue).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};
    use joseph_contracts::Instrument;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// The real `nasdaqlisted.txt` header (Python `_rows` keys rows by it).
    const NASDAQ_HEADER: &str = "Symbol|Security Name|Market Category|Test Issue|Financial Status|Round Lot Size|ETF|NextShares";
    /// A two-row Nasdaq file with a footer.
    const NASDAQ_FILE: &str = concat!(
        "Symbol|Security Name|Market Category|Test Issue|Financial Status|Round Lot Size|ETF|NextShares\n",
        "AAPL|Apple Inc. Common Stock|Q|N|Normal|100||N\n",
        "QQQ|Invesco QQQ Trust, Series 1|Q|N|Normal|100|Y|N\n",
        "File Creation Time:12/21/2026 10:01:00 Eastern\n",
    );
    /// A four-row other-exchanges file with a footer.
    const OTHER_FILE: &str = concat!(
        "ACT Symbol|Security Name|Exchange|CQS Symbol|ETF|Round Lot Size|Test Issue|NextShares\n",
        "GOVT|Bond ETF|Z||Y|100|N|N\n",
        "F|Ford Motor Company|N||N|100|N|N\n",
        "PSA|Preferred Stock Series A|P||N|100|N|N\n",
        "IEXCO|IEX Only Listing|V||N|100|N|N\n",
        "File Creation Time:12/21/2026 10:01:00 Eastern\n",
    );

    /// Clock reading a settable counter.
    struct Mutable(AtomicU64);

    impl Clock for Mutable {
        /// Returns the counter.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Serves the two canned directory files over HTTP and returns the
    /// port, counting every request in `hits`.
    async fn serve_directory(nasdaq: String, other: String, hits: Arc<AtomicUsize>) -> u16 {
        let nasdaq_hits = hits.clone();
        let other_hits = hits;
        let app = Router::new()
            .route(
                NASDAQ_LISTED,
                get(move || {
                    let hits = nasdaq_hits.clone();
                    let body = nasdaq.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        body
                    }
                }),
            )
            .route(
                OTHER_LISTED,
                get(move || {
                    let hits = other_hits.clone();
                    let body = other.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        body
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a local port is free");
        let port = listener.local_addr().expect("the listener is bound").port();
        tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("the test server serves");
        });
        port
    }

    /// Maps the directory symbols like Python's `alpaca_symbol`
    /// (`test_alpaca.py::test_symbols_map_to_the_id_and_alpaca_form`).
    #[test]
    fn maps_symbols_to_the_id_and_alpaca_form() {
        for (raw, expected) in [
            ("AAPL", Some("AAPL")),
            ("BRK.B", Some("BRK.B")),
            ("BRK-B", Some("BRK.B")),
            ("brk.a", Some("BRK.A")),
            ("ABR$D", None),
            ("AAC.U", None),
            ("AAC.W", None),
            ("AIIA.R", None),
            ("TOOLONG", None),
        ] {
            assert_eq!(symbol(raw).as_deref(), expected, "{raw}");
        }
        // Whitespace trims and an empty symbol drops.
        assert_eq!(symbol(" aapl "), Some("AAPL".into()));
        assert_eq!(symbol("  "), None);
        // Two class dots and a six-letter base are outside the pattern.
        assert_eq!(symbol("A.B.C"), None);
        assert_eq!(symbol("TOOLONG2"), None);
    }

    /// Classifies bonds like Python's `bond_class`
    /// (`test_alpaca.py::test_bond_classification_uses_list_and_etf_names`).
    #[test]
    fn bond_classification_uses_list_and_etf_names() {
        assert_eq!(bond_class("TLT", "x", true), "BOND");
        assert_eq!(bond_class("XYZ", "Total Bond Market ETF", true), "BOND");
        assert_eq!(bond_class("XYZ", "Treasury Wine", false), "EQUITY");
        assert_eq!(bond_class("XYZ", "Bondholders Corp", true), "EQUITY");
        // Word boundaries: a hyphen or an s-boundary decides.
        assert_eq!(bond_class("XYZ", "Bond-like Fund", true), "BOND");
        assert_eq!(bond_class("XYZ", "Bonds Fund", true), "EQUITY");
        // The bond list applies with or without the ETF flag.
        assert_eq!(
            bond_class("SGOV", "iShares 0-3 Month Treasury Bond ETF", false),
            "BOND"
        );
    }

    /// An empty directory lists nothing for any of the three venues
    /// (`test_alpaca.py`'s empty `parse_directory` assertion).
    #[test]
    fn empty_directory_lists_nothing() {
        let directory = parse_directory("", "", 0);
        assert_eq!(directory.len(), 3);
        for venue in [Venue::Nasdaq, Venue::Nyse, Venue::Cboe] {
            assert_eq!(directory.get(&venue), Some(&Vec::new()));
        }
    }

    /// Parses both files like Python's `parse_directory`: the Nasdaq
    /// rows serve Nasdaq, the exchange-coded rows serve the NYSE family
    /// and Cboe BZX, and test issues, units and IEX rows drop.
    #[test]
    fn parses_both_directory_files() {
        let directory = parse_directory(NASDAQ_FILE, OTHER_FILE, 1_000);
        let nasdaq = directory.get(&Venue::Nasdaq).expect("the nasdaq entry");
        assert_eq!(nasdaq.len(), 2);
        let aapl = &nasdaq[0];
        assert_eq!(aapl["instrument_id"], "nasdaq:stock:AAPL");
        assert_eq!(aapl["key"]["venue"], "nasdaq");
        assert_eq!(aapl["key"]["market_type"], "stock");
        assert_eq!(aapl["key"]["venue_market_id"], "AAPL");
        assert_eq!(aapl["key"]["canonical_base"], "AAPL");
        assert_eq!(aapl["key"]["quote"], "USD");
        assert_eq!(aapl["key"]["settlement"], "USD");
        assert_eq!(aapl["key"]["instrument_version"], 1);
        assert_eq!(aapl["display_symbol"], "AAPL");
        assert_eq!(aapl["tick_size"], "0.01");
        assert_eq!(aapl["lot_size"], "1");
        assert_eq!(aapl["min_qty"], "1");
        assert_eq!(aapl["max_qty"], Value::Null);
        assert_eq!(aapl["min_notional"], Value::Null);
        assert_eq!(aapl["contract_multiplier"], "1");
        assert_eq!(aapl["linear"], true);
        assert_eq!(aapl["status"], "TRADING");
        assert_eq!(aapl["funding_interval_hours"], Value::Null);
        assert_eq!(aapl["max_leverage"], Value::Null);
        assert_eq!(aapl["asset_class"], "EQUITY");
        assert_eq!(aapl["source"], "nasdaqtrader.symdir");
        assert_eq!(aapl["as_of_ms"], 1_000);
        assert_eq!(aapl["calendar"], "XNYS");
        assert_eq!(aapl["listing_exchange"], "Nasdaq");
        assert_eq!(
            aapl["tick_ladder"],
            json!([
                {"min_price": "0", "tick_size": "0.0001"},
                {"min_price": "1", "tick_size": "0.01"},
            ])
        );
        assert_eq!(aapl["price_limit_pct"], Value::Null);
        assert_eq!(aapl["board_lot"], Value::Null);
        assert_eq!(aapl["name"], "Apple Inc. Common Stock");
        assert_eq!(aapl["local_name"], Value::Null);
        // The ETF flag switches the market type to `etf` (the Python
        // adapter answers `nasdaq:etf:QQQ` for the streamed QQQ).
        assert_eq!(nasdaq[1]["instrument_id"], "nasdaq:etf:QQQ");
        let nyse = directory.get(&Venue::Nyse).expect("the nyse entry");
        assert_eq!(nyse.len(), 2);
        assert_eq!(nyse[0]["instrument_id"], "nyse:stock:F");
        assert_eq!(nyse[0]["listing_exchange"], "NYSE");
        // P serves NYSE Arca; the IEX row (code V) drops.
        assert_eq!(nyse[1]["instrument_id"], "nyse:stock:PSA");
        assert_eq!(nyse[1]["listing_exchange"], "NYSE Arca");
        let cboe = directory.get(&Venue::Cboe).expect("the cboe entry");
        assert_eq!(cboe.len(), 1);
        assert_eq!(cboe[0]["instrument_id"], "cboe:etf:GOVT");
        assert_eq!(cboe[0]["listing_exchange"], "Cboe BZX");
        // GOVT is on the bond list (the adapter notes cite it as the
        // Cboe BZX example).
        assert_eq!(cboe[0]["asset_class"], "BOND");
        // Every ID lies within the contract alphabet.
        for venue in [Venue::Nasdaq, Venue::Nyse, Venue::Cboe] {
            for body in directory.get(&venue).expect("the entry") {
                let id = body["instrument_id"].as_str().unwrap();
                assert!(id.parse::<Instrument>().is_ok(), "{id}");
            }
        }
    }

    /// Drops test issues and unverified forms and reads short rows: a
    /// row missing the Test Issue column drops like Python's
    /// `row.get("Test Issue") != "N"`, a blank line drops, and an empty
    /// security name leaves the name null.
    #[test]
    fn handles_test_issues_short_rows_and_empty_names() {
        let nasdaq = format!(
            "{NASDAQ_HEADER}\n\
             TESTCO|Test Issue Company|Q|Y|Normal|100||N\n\
             AAC.U|Units Trust|S|N|Normal|100||N\n\
             SHORT|Row Without The Test Issue Column|Q\n\
             BRK.B|Berkshire Hathaway Inc. New|Q|N|Normal|100||N\n\
             \n\
             EMPTY|   |Q|N|Normal|100||N\n\
             File Creation Time:12/21/2026 10:01:00 Eastern\n"
        );
        let directory = parse_directory(&nasdaq, "", 0);
        let rows = directory.get(&Venue::Nasdaq).expect("the nasdaq entry");
        // The test issue, the units, the short row and the blank line
        // drop; BRK.B is a class share and EMPTY keeps an empty trimmed
        // name out.
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["instrument_id"], "nasdaq:stock:BRK.B");
        assert_eq!(rows[0]["name"], "Berkshire Hathaway Inc. New");
        assert_eq!(rows[1]["instrument_id"], "nasdaq:stock:EMPTY");
        assert_eq!(rows[1]["name"], Value::Null);
        // The blank security name trims to no name, and the row is an
        // equity.
        assert_eq!(rows[1]["asset_class"], "EQUITY");
    }

    /// Serves the venue listings from the cached directory: one fetch
    /// pair per six hours, every venue reading its own rows (Python
    /// `AlpacaSource.listings`).
    #[tokio::test]
    async fn caches_the_directory_for_six_hours() {
        let hits = Arc::new(AtomicUsize::new(0));
        let port =
            serve_directory(NASDAQ_FILE.to_owned(), OTHER_FILE.to_owned(), hits.clone()).await;
        let clock = Arc::new(Mutable(AtomicU64::new(1_000)));
        let origin = format!("http://127.0.0.1:{port}");
        let directory = Arc::new(DirectoryCache::new(&origin, clock.clone()).unwrap());
        let nasdaq = DirectoryListing::new(directory.clone(), Venue::Nasdaq);
        assert_eq!(nasdaq.venue(), Venue::Nasdaq);
        let bodies = nasdaq.list().await.unwrap();
        assert_eq!(bodies.len(), 2);
        // The second listing reads the cache: no further requests.
        assert_eq!(nasdaq.list().await.unwrap().len(), 2);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        // The other venues read the same cache.
        let nyse = DirectoryListing::new(directory.clone(), Venue::Nyse);
        assert_eq!(nyse.list().await.unwrap().len(), 2);
        let cboe = DirectoryListing::new(directory, Venue::Cboe);
        assert_eq!(cboe.list().await.unwrap().len(), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        // Past the six-hour lifetime the directory refetches, and the
        // listings carry the new fetch time.
        clock.0.store(1_000 + CACHE_TTL_MS + 1, Ordering::SeqCst);
        let bodies = nasdaq.list().await.unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 4);
        assert_eq!(bodies[0]["as_of_ms"], 1_000 + CACHE_TTL_MS + 1);
        // Within the fresh window the cached fetch time stays.
        assert_eq!(
            nasdaq.list().await.unwrap()[0]["as_of_ms"],
            1_000 + CACHE_TTL_MS + 1
        );
    }
}
