// SPDX-License-Identifier: MIT
//! TWSE stock and ETF listings from the exchange's OpenAPI tables, as
//! Python's `twse.instruments.parse_instruments` builds them: the listed
//! universe (`STOCK_DAY_ALL`) crossed with the company table
//! (`t187ap03_L`) and the fund table (`t187ap47_L`), where a company code
//! is a stock on the stock tick ladder and a fund code an ETF on the ETF
//! ladder — foreign-currency counters (a sixth character K, M, S or C) are
//! not served. The first-five-day (`TWT88U`) and suspension (`TWTAWU`)
//! reports lift the price limit and halt codes; every listing carries the
//! board lot, the XTAI calendar, the TWD quote and the English and Chinese
//! names with their HTML entities decoded. This module also hosts the
//! shared security-listing facts the TPEx listings reuse, as Python's
//! `tpex` imports them from `twse`.

use super::{VenueListing, get_json, text, truthy};
use crate::http;
use futures_util::future::BoxFuture;
use jiff::civil::Date;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError, calendar::XTAI};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// Public OpenAPI origin serving the listing tables.
pub const DEFAULT_ORIGIN: &str = "https://openapi.twse.com.tw";
/// Shares per board lot of a listing (Python `BOARD_LOT`).
pub(crate) const BOARD_LOT: &str = "1000";
/// Daily price limit of a domestic security, in percent (Python
/// `_PRICE_LIMIT`).
pub(crate) const PRICE_LIMIT: &str = "10";
/// Daily price limit of a domestic leveraged fund, in percent (Python
/// `_LEVERAGED_LIMIT`).
pub(crate) const LEVERAGED_LIMIT: &str = "20";
/// Minimum price increment of a listing (Python `_ZERO_TICK`).
const ZERO_TICK: &str = "0.01";
/// TWSE stock ticks (營業細則 §62), as Python's `STOCK_TICKS` does.
pub(crate) const STOCK_TICKS: [(&str, &str); 6] = [
    ("0", "0.01"),
    ("10", "0.05"),
    ("50", "0.1"),
    ("100", "0.5"),
    ("500", "1"),
    ("1000", "5"),
];
/// TWSE ETF ticks (below 50 TWD 0.01, from 50 TWD 0.05), as Python's
/// `ETF_TICKS` does.
pub(crate) const ETF_TICKS: [(&str, &str); 2] = [("0", "0.01"), ("50", "0.05")];
/// Sixth characters marking a foreign-currency counter (Python
/// `_FOREIGN_CURRENCY`).
const FOREIGN_CURRENCY: &str = "KMSC";
/// Provenance of the TWSE listing tables.
const SOURCE: &str = "twse.rest";

/// One security's listing facts, as Python's `ListingMeta` does.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListingMeta {
    /// Short Chinese name.
    pub name: String,
    /// Listing date, when published.
    pub listed: Option<Date>,
    /// True for exchange-traded funds.
    pub etf: bool,
}

/// Returns the text of `row`'s `field` as Python's `str(row.get(field,
/// ""))` writes it: a missing field is empty and an existing one takes its
/// `str()`.
pub(crate) fn field(row: &Value, field: &str) -> String {
    match row.get(field) {
        None => String::new(),
        Some(value) => text(Some(value)),
    }
}

/// Returns the text of `row`'s `field` as Python's `str(row.get(field) or
/// "")` writes it: a missing, null, false, zero or empty field is empty and
/// any other value takes its `str()`.
pub(crate) fn or_field(row: &Value, field: &str) -> String {
    match row.get(field) {
        Some(value) if truthy(Some(value)).is_some() => text(Some(value)),
        _ => String::new(),
    }
}

/// Returns the text of the first truthy field of `row`, or Python's
/// `str(None)` when every field is falsy, as `str(row.get(a) or
/// row.get(b))` does.
pub(crate) fn first_or(row: &Value, first: &str, second: &str) -> String {
    if let Some(value) = row.get(first).filter(|value| truthy(Some(value)).is_some()) {
        return text(Some(value));
    }
    match row.get(second) {
        None => "None".into(),
        Some(value) => text(Some(value)),
    }
}

/// Returns `text` unless it is empty, as Python's `text or None` does.
pub(crate) fn name_or_none(text: &str) -> Option<&str> {
    if text.is_empty() { None } else { Some(text) }
}

/// Decodes the character references the exchanges publish in their names
/// — the five XML entities, `&nbsp;` and decimal and hexadecimal numeric
/// references, semicolon-optional like Python's pattern — as Python's
/// `html.unescape` does for them; a reference outside this set stays as
/// written, as an unknown Python entity does.
pub(crate) fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('&') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match reference(after) {
            Some((decoded, used)) => {
                out.push(decoded);
                rest = &after[used..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Decodes one character reference at the start of `after`, returning its
/// character and the consumed length.
fn reference(after: &str) -> Option<(char, usize)> {
    for (name, decoded) in [
        ("amp;", '&'),
        ("lt;", '<'),
        ("gt;", '>'),
        ("quot;", '"'),
        ("apos;", '\''),
        ("nbsp;", '\u{a0}'),
    ] {
        if after.starts_with(name) {
            return Some((decoded, name.len()));
        }
    }
    let body = after.strip_prefix('#')?;
    let (hex, prefix, body) = match body.strip_prefix(['x', 'X']) {
        Some(body) => (true, 1, body),
        None => (false, 0, body),
    };
    let is_digit = if hex {
        |byte: u8| byte.is_ascii_hexdigit()
    } else {
        |byte: u8| byte.is_ascii_digit()
    };
    let count = body.bytes().take_while(|&byte| is_digit(byte)).count();
    if count == 0 {
        return None;
    }
    let radix = if hex { 16 } else { 10 };
    let decoded = char::from_u32(u32::from_str_radix(&body[..count], radix).ok()?)?;
    // The semicolon is optional, as Python's numeric pattern allows.
    let semicolon = usize::from(body.as_bytes().get(count) == Some(&b';'));
    Some((decoded, 1 + prefix + count + semicolon))
}

/// Parses a listing date in either form the exchanges publish, as Python's
/// `dates.listing_date` does: the company tables use the eight-digit
/// Gregorian `19940905`, the fund table the seven-digit ROC `0920630`;
/// malformed text is no listing date.
pub(crate) fn listing_date(text: &str) -> Option<Date> {
    let digits = text.trim();
    if digits.len() == 8 && digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Date::new(
            digits[..4].parse().ok()?,
            digits[4..6].parse().ok()?,
            digits[6..8].parse().ok()?,
        )
        .ok();
    }
    crate::twse::roc_date(digits)
}

/// Returns whether `code` is a six-character code whose sixth character is
/// one of `currencies`, as Python's `len(code) == 6 and code[5] in ...`
/// does.
fn sixth_in(code: &str, currencies: &str) -> bool {
    code.chars().count() == 6
        && code
            .chars()
            .nth(5)
            .is_some_and(|mark| currencies.contains(mark))
}

/// Returns whether a `t187ap47_L` `fund` holds foreign constituents
/// (Python `_fund_is_foreign`).
fn fund_is_foreign(fund: &Value) -> bool {
    field(fund, "是否包含國外成分股").trim() == "是"
}

/// Classifies an ETF as BOND or EQUITY, as Python's `etf_asset_class`
/// does: a `B` sixth character, a bond fund type (債券) or a bond index
/// (債券 or 公债 without 股) is a bond fund.
pub fn etf_asset_class(code: &str, fund: &Value) -> &'static str {
    if sixth_in(code, "B") {
        return "BOND";
    }
    let kind = field(fund, "基金類型");
    if kind.contains("債券") {
        return "BOND";
    }
    let index = field(fund, "標的指數/追蹤指數名稱");
    if (index.contains("債券") || index.contains("公債")) && !index.contains("股") {
        return "BOND";
    }
    "EQUITY"
}

/// Returns an ETF's daily price limit in percent, as Python's
/// `etf_price_limit` does: funds with foreign constituents are unlimited,
/// domestic 2x leveraged funds (an `L` suffix) move 20 %, other domestic
/// funds 10 %.
pub fn etf_price_limit(code: &str, fund: &Value) -> Option<&'static str> {
    if fund_is_foreign(fund) {
        return None;
    }
    if code.ends_with('L') {
        return Some(LEVERAGED_LIMIT);
    }
    Some(PRICE_LIMIT)
}

/// Returns the codes in their first five trading days as of `today`, as
/// Python's `_unlimited_codes` does from `TWT88U` rows.
fn unlimited_codes(rows: &[&Value], today: Date) -> HashSet<String> {
    let mut codes = HashSet::new();
    for row in rows {
        let Some(fifth) = crate::twse::roc_date(&field(row, "5thTradingDate")) else {
            continue;
        };
        if today <= fifth {
            codes.insert(field(row, "SecurCode").trim().to_owned());
        }
    }
    codes
}

/// Returns the codes whose trading is suspended as of `today`, as
/// Python's `_halted_codes` does from `TWTAWU` rows.
fn halted_codes(rows: &[&Value], today: Date) -> HashSet<String> {
    let mut codes = HashSet::new();
    for row in rows {
        let Some(halted) = crate::twse::roc_date(&field(row, "TradingHaltDate")) else {
            continue;
        };
        let resumes = crate::twse::roc_date(&field(row, "TradingResumptionDate"));
        if halted <= today && resumes.is_none_or(|resumes| today < resumes) {
            codes.insert(field(row, "Code").trim().to_owned());
        }
    }
    codes
}

/// Returns the rows of a listing `payload` — a JSON array — as Python's
/// `payload or []` feeds them: null gives no rows and another shape fails
/// the listing.
pub(crate) fn table(payload: &Value) -> Result<Vec<&Value>, MarketError> {
    match payload {
        Value::Array(items) => Ok(items.iter().collect()),
        Value::Null => Ok(Vec::new()),
        _ => Err(MarketError::Unavailable),
    }
}

/// Returns the contract `Instrument` body of one TWSE or TPEx security
/// listing, as Python's `Instrument.to_contract` writes it: the code as
/// base, symbol and native ID, TWD quoted and settled, unit lots, the
/// venue's tick ladder and board lot, the price limit in percent and the
/// English and Chinese names.
#[allow(clippy::too_many_arguments)]
pub(crate) fn body(
    venue: Venue,
    listing_exchange: &str,
    source: &str,
    market_type: MarketType,
    code: &str,
    asset_class: &str,
    price_limit: Option<&str>,
    status: &str,
    ladder: &[(&str, &str)],
    name: Option<&str>,
    local_name: Option<&str>,
    now_ms: u64,
) -> Value {
    json!({
        "instrument_id": format!(
            "{}:{}:{code}",
            venue.as_str(),
            market_type.as_str()
        ),
        "key": {
            "venue": venue.as_str(),
            "market_type": market_type.as_str(),
            "venue_market_id": code,
            "canonical_base": code,
            "quote": "TWD",
            "settlement": "TWD",
            "instrument_version": 1,
        },
        "display_symbol": code,
        "tick_size": ZERO_TICK,
        "lot_size": "1",
        "min_qty": "1",
        "max_qty": null,
        "min_notional": null,
        "contract_multiplier": "1",
        "linear": true,
        "status": status,
        "funding_interval_hours": null,
        "max_leverage": null,
        "asset_class": asset_class,
        "source": source,
        "as_of_ms": now_ms,
        "calendar": "XTAI",
        "listing_exchange": listing_exchange,
        "tick_ladder": ladder
            .iter()
            .map(|(min_price, tick)| json!({"min_price": min_price, "tick_size": tick}))
            .collect::<Vec<_>>(),
        "price_limit_pct": price_limit,
        "board_lot": BOARD_LOT,
        "name": name,
        "local_name": local_name,
    })
}

/// Builds the TWSE stock and ETF instruments of the `day_all` universe, as
/// Python's `parse_instruments` does. Returns the contract bodies in
/// universe order and the listing metadata per code.
///
/// Args:
/// * `day_all`: `STOCK_DAY_ALL` rows (the listed universe).
/// * `companies`: `t187ap03_L` rows.
/// * `funds`: `t187ap47_L` rows.
/// * `first_five`: `TWT88U` rows.
/// * `halts`: `TWTAWU` rows.
/// * `now_ms`: Fetch time.
///
/// Returns:
/// Instruments and listing metadata per code.
pub fn parse_instruments(
    day_all: &Value,
    companies: &Value,
    funds: &Value,
    first_five: &Value,
    halts: &Value,
    now_ms: u64,
) -> Result<(Vec<Value>, HashMap<String, ListingMeta>), MarketError> {
    let day_all = table(day_all)?;
    let companies = table(companies)?;
    let funds = table(funds)?;
    let first_five = table(first_five)?;
    let halts = table(halts)?;
    // Python's `dates.taipei_date(now_ms)`; a timestamp beyond the jiff
    // range has no Taipei date, and no report names one either.
    let today = XTAI.local_day(now_ms).unwrap_or(Date::MAX);
    // Python's `{str(row.get("公司代號", "")).strip(): row}` dicts: the
    // last row of a code wins.
    let mut by_company: HashMap<String, &Value> = HashMap::new();
    for row in companies {
        by_company.insert(field(row, "公司代號").trim().to_owned(), row);
    }
    let mut by_fund: HashMap<String, &Value> = HashMap::new();
    for row in funds {
        by_fund.insert(field(row, "基金代號").trim().to_owned(), row);
    }
    let unlimited = unlimited_codes(&first_five, today);
    let halted = halted_codes(&halts, today);
    let mut bodies: Vec<Value> = Vec::new();
    let mut meta: HashMap<String, ListingMeta> = HashMap::new();
    for record in day_all {
        let code = field(record, "Code").trim().to_owned();
        let name = field(record, "Name").trim().to_owned();
        let company = by_company.get(code.as_str()).copied();
        let fund = by_fund.get(code.as_str()).copied();
        let (market_type, ladder, asset, limit, english, listed_text) =
            if let Some(company) = company {
                (
                    MarketType::Stock,
                    &STOCK_TICKS[..],
                    "EQUITY",
                    Some(PRICE_LIMIT),
                    or_field(company, "英文簡稱"),
                    field(company, "上市日期"),
                )
            } else if let Some(fund) = fund.filter(|_| !sixth_in(&code, FOREIGN_CURRENCY)) {
                (
                    MarketType::Etf,
                    &ETF_TICKS[..],
                    etf_asset_class(&code, fund),
                    etf_price_limit(&code, fund),
                    or_field(fund, "基金英文名稱"),
                    field(fund, "上市日期"),
                )
            } else {
                continue;
            };
        let listed = listing_date(&listed_text);
        // A first-five-day listing has no price limit.
        let limit = if unlimited.contains(&code) {
            None
        } else {
            limit
        };
        let status = if halted.contains(&code) {
            "HALTED"
        } else {
            "TRADING"
        };
        bodies.push(body(
            Venue::Twse,
            "TWSE",
            SOURCE,
            market_type,
            &code,
            asset,
            limit,
            status,
            ladder,
            name_or_none(unescape(&english).trim()),
            name_or_none(&unescape(&name)),
            now_ms,
        ));
        meta.insert(
            code,
            ListingMeta {
                name,
                listed,
                etf: market_type == MarketType::Etf,
            },
        );
    }
    Ok((bodies, meta))
}

/// Lists the TWSE stock and ETF universe.
pub struct TwseListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// OpenAPI origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl TwseListing {
    /// Lists from `origin`, stamping fetch times with `clock`. Returns
    /// Unavailable when the HTTP client cannot initialize.
    pub fn new(origin: impl Into<String>, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            client: http::client()?,
            origin: origin.into(),
            clock,
        })
    }
}

impl VenueListing for TwseListing {
    /// Returns TWSE.
    fn venue(&self) -> Venue {
        Venue::Twse
    }

    /// Fetches the five listing tables at once, as Python's
    /// `_load_instruments` gathers them, and parses the universe.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = |path: &str| format!("{}{path}", self.origin);
            let replies = futures_util::future::join_all([
                get_json(&self.client, &url("/v1/exchangeReport/STOCK_DAY_ALL"), &[]),
                get_json(&self.client, &url("/v1/opendata/t187ap03_L"), &[]),
                get_json(&self.client, &url("/v1/opendata/t187ap47_L"), &[]),
                get_json(&self.client, &url("/v1/exchangeReport/TWT88U"), &[]),
                get_json(&self.client, &url("/v1/exchangeReport/TWTAWU"), &[]),
            ])
            .await;
            // As `asyncio.gather`: the first failing reply fails the listing.
            let payloads: Vec<Value> = replies.into_iter().collect::<Result<_, _>>()?;
            let Ok([day_all, companies, funds, first_five, halts]) =
                <[Value; 5]>::try_from(payloads)
            else {
                return Err(MarketError::Unavailable);
            };
            let now_ms = self.clock.now_ms();
            let (bodies, _) =
                parse_instruments(&day_all, &companies, &funds, &first_five, &halts, now_ms)?;
            Ok(super::unique(bodies))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};
    use joseph_contracts::Instrument;

    /// 2026-11-24 10:00 Taipei, the Python test's fetch time.
    const TEST_NOW: u64 = 1_795_485_600_000;

    /// Loads a captured listing table from the fixtures.
    macro_rules! table {
        ($name:literal) => {
            serde_json::from_str(include_str!(concat!(
                "../../fixtures/twse/",
                $name,
                ".json"
            )))
            .unwrap()
        };
    }

    /// Lists the halted code without a limit and the listed one with it,
    /// as the Python `test_listing_rules_mark_halts_and_first_five_days`
    /// vector does.
    #[test]
    fn marks_halts_and_first_five_days() {
        let day_all = json!([
            {"Code": "2330", "Name": "台積電"},
            {"Code": "9999", "Name": "x"},
        ]);
        let companies = json!([{"公司代號": "2330", "上市日期": ""}]);
        let halts = json!([
            {"Code": "2330", "TradingHaltDate": "1151124", "TradingResumptionDate": ""},
            {"Code": "1", "TradingHaltDate": "bad"},
        ]);
        let first_five = json!([
            {"SecurCode": "2330", "5thTradingDate": "1151128"},
            {"SecurCode": "2", "5thTradingDate": "bad"},
        ]);
        let (bodies, meta) = parse_instruments(
            &day_all,
            &companies,
            &json!([]),
            &first_five,
            &halts,
            TEST_NOW,
        )
        .unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["instrument_id"], "twse:stock:2330");
        assert_eq!(bodies[0]["status"], "HALTED");
        assert_eq!(bodies[0]["price_limit_pct"], Value::Null);
        assert_eq!(meta["2330"].listed, None);
        assert!(!meta["2330"].etf);
        // The body still carries the exchange facts.
        assert_eq!(bodies[0]["listing_exchange"], "TWSE");
        assert_eq!(bodies[0]["calendar"], "XTAI");
        assert_eq!(bodies[0]["board_lot"], "1000");
        assert_eq!(bodies[0]["key"]["quote"], "TWD");
        assert_eq!(bodies[0]["name"], Value::Null);
        assert_eq!(bodies[0]["local_name"], "台積電");
    }

    /// Classifies bond suffixes, bond fund types and bond indexes as
    /// BOND, as the Python `test_etf_classes_follow_code_type_and_index`
    /// vector does.
    #[test]
    fn etf_classes_follow_code_type_and_index() {
        assert_eq!(etf_asset_class("00865B", &json!({})), "BOND");
        assert_eq!(
            etf_asset_class("00982D", &json!({"基金類型": "主動式(債券)"})),
            "BOND"
        );
        assert_eq!(
            etf_asset_class("00680L", &json!({"標的指數/追蹤指數名稱": "美國公債2倍"})),
            "BOND"
        );
        assert_eq!(
            etf_asset_class("00981T", &json!({"標的指數/追蹤指數名稱": "債股平衡"})),
            "EQUITY"
        );
        // Foreign constituents are unlimited; an `L` suffix moves 20 %.
        assert_eq!(
            etf_price_limit("00646", &json!({"是否包含國外成分股": "是"})),
            None
        );
        assert_eq!(etf_price_limit("00631L", &json!({})), Some("20"));
        assert_eq!(etf_price_limit("0050", &json!({})), Some("10"));
    }

    /// Decodes the character references the venues publish.
    #[test]
    fn decodes_name_references() {
        assert_eq!(unescape("Yuanta S&amp;P 500 ETF"), "Yuanta S&P 500 ETF");
        assert_eq!(unescape("元大S&amp;P500"), "元大S&P500");
        assert_eq!(unescape("&lt;tag&gt; &#39;x&#x27;"), "<tag> 'x'");
        assert_eq!(unescape("A & B &unknown;"), "A & B &unknown;");
        assert_eq!(name_or_none(""), None);
        assert_eq!(name_or_none("台積電"), Some("台積電"));
    }

    /// Parses both listing-date forms the exchanges publish.
    #[test]
    fn parses_both_listing_dates() {
        assert_eq!(
            listing_date("19940905"),
            Some(Date::new(1994, 9, 5).unwrap())
        );
        // The fund table's ROC `0920630` is 2003-06-30.
        assert_eq!(
            listing_date("0920630"),
            Some(Date::new(2003, 6, 30).unwrap())
        );
        assert_eq!(listing_date(""), None);
        assert_eq!(listing_date("bad"), None);
    }

    /// Lists the captured fixtures exactly like the Python parser does,
    /// against the committed golden of `fixtures/listings/twse.json`.
    #[test]
    fn matches_python_goldens() {
        let (bodies, meta) = parse_instruments(
            &table!("stock_day_all"),
            &table!("t187ap03_L"),
            &table!("t187ap47_L"),
            &table!("twt88u"),
            &table!("twtawu"),
            NOW_MS,
        )
        .unwrap();
        let listed = crate::listings::unique(bodies);
        assert_matches(&listed, include_str!("../../fixtures/listings/twse.json"));
        // The foreign-currency fund and the unlisted codes are not served.
        assert!(meta.contains_key("0050"));
        assert!(!meta.contains_key("00625K"));
        assert!(!meta.contains_key("2881A"));
        assert!(!meta.contains_key("01001T"));
        // Company listings date Gregorian, fund listings ROC.
        assert_eq!(meta["2330"].listed, Some(Date::new(1994, 9, 5).unwrap()));
        assert_eq!(meta["0050"].listed, Some(Date::new(2003, 6, 30).unwrap()));
        assert!(!meta["2330"].etf);
        assert!(meta["0050"].etf);
        assert_eq!(meta["2330"].name, "台積電");
        // The bond ETF keeps its class and the unlimited fund its null limit.
        let bodies: HashMap<&str, &Value> = listed
            .iter()
            .map(|body| (body["instrument_id"].as_str().unwrap(), body))
            .collect();
        assert_eq!(bodies["twse:etf:00865B"]["asset_class"], "BOND");
        assert_eq!(bodies["twse:etf:00865B"]["price_limit_pct"], Value::Null);
        assert_eq!(bodies["twse:etf:00646"]["price_limit_pct"], Value::Null);
        assert_eq!(bodies["twse:etf:00646"]["name"], "Yuanta S&P 500 ETF");
        assert_eq!(bodies["twse:etf:00631L"]["price_limit_pct"], "20");
        assert_eq!(bodies["twse:etf:0050"]["price_limit_pct"], "10");
        assert_eq!(
            bodies["twse:stock:2330"]["tick_ladder"][5]["tick_size"],
            "5"
        );
        assert_eq!(
            bodies["twse:etf:0050"]["tick_ladder"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        // Every ID lies within the contract alphabet.
        for body in bodies.values() {
            let id = body["instrument_id"].as_str().unwrap();
            assert!(id.parse::<Instrument>().is_ok(), "{id}");
        }
    }
}
