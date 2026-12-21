// SPDX-License-Identifier: MIT
//! TPEx mainboard stock and ETF listings from the exchange's OpenAPI
//! tables, as Python's `tpex.parse_instruments` builds them: the trading
//! universe (`tpex_mainboard_quotes`) crossed with the company table
//! (`mopsfin_t187ap03_O`), where a company code is a stock and an
//! ETF code (the `00`-prefixed five- or six-character codes, foreign-
//! currency counters with a sixth character K or C excluded) an ETF on
//! TWSE's ladders. The first-five-day (`tpex_ipo_no_limit`) and suspension
//! (`tpex_cmode`) reports lift the price limit and halt codes, and the
//! all-nines limit-up sentinel (`9999.95`, `99999.95`) marks the
//! unlimited securities. Suspended companies the quotes drop are listed
//! as halted stocks. The shared listing facts live in [`super::twse`], as
//! Python's `tpex` imports them from `twse`.

use super::{
    VenueListing, get_json,
    twse::{
        ETF_TICKS, ListingMeta, PRICE_LIMIT, STOCK_TICKS, body, field, first_or, listing_date,
        name_or_none, or_field, table, unescape,
    },
};
use crate::http;
use futures_util::future::BoxFuture;
use jiff::civil::Date;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError, calendar::XTAI};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// Public OpenAPI origin serving the listing tables.
pub const DEFAULT_ORIGIN: &str = "https://www.tpex.org.tw/openapi";
/// Provenance of the TPEx listing tables.
const SOURCE: &str = "tpex.rest";
/// Exchange that lists a TPEx security (Python `LISTING_EXCHANGE`).
const LISTING_EXCHANGE: &str = "TPEx";
/// Sixth characters marking a foreign-currency counter (Python
/// `_FOREIGN_CURRENCY`): the counter trades in a foreign currency.
const FOREIGN_CURRENCY: &str = "KC";
/// ``tpex_cmode`` suspension flags: a half- or full-width Y (Python
/// `_FLAG`).
const FLAGS: [&str; 2] = ["Y", "\u{ff39}"];

/// Returns whether `code` is a TWD-traded ETF, as Python's
/// `is_etf_code` does: a `00`-prefixed five- or six-character code that
/// is not a foreign-currency counter.
pub fn is_etf_code(code: &str) -> bool {
    if !code.starts_with("00") || !matches!(code.chars().count(), 5 | 6) {
        return false;
    }
    !sixth_in(code, FOREIGN_CURRENCY)
}

/// Returns whether the sixth character of the six-character `code` is one
/// of `currencies`, as Python's `len(code) == 6 and code[5] in ...` does.
fn sixth_in(code: &str, currencies: &str) -> bool {
    code.chars().count() == 6
        && code
            .chars()
            .nth(5)
            .is_some_and(|mark| currencies.contains(mark))
}

/// Classifies a TPEx ETF as BOND or EQUITY, as Python's
/// `etf_asset_class` does: a `B` or `D` sixth character or a bond name
/// (債 without 股) is a bond fund.
pub fn etf_asset_class(code: &str, name: &str) -> &'static str {
    if sixth_in(code, "BD") {
        return "BOND";
    }
    if name.contains('債') && !name.contains('股') {
        return "BOND";
    }
    "EQUITY"
}

/// Returns whether a `tpex_mainboard_quotes` `record` publishes no price
/// limit, as Python's `unlimited` does: the limit-up is an all-nines
/// sentinel (`9999.95` on MIS, `99999.95` on the feed since 2026-12) —
/// any integer part of four or more nines.
fn unlimited(record: &Value) -> bool {
    let Some(value) = crate::twse::number(&field(record, "NextLimitUp")) else {
        return false;
    };
    let text = value.to_string();
    let integer = text.split_once('.').map_or(text.as_str(), |(part, _)| part);
    integer.len() >= 4 && integer.bytes().all(|byte| byte == b'9')
}

/// Returns an ETF's daily price limit in percent, as Python's
/// `etf_price_limit` does: the unlimited securities have none, domestic
/// leveraged funds (an `L` suffix) move 20 % and other domestic funds
/// 10 %.
pub fn etf_price_limit(code: &str, record: &Value) -> Option<&'static str> {
    if unlimited(record) {
        return None;
    }
    if code.ends_with('L') {
        return Some(super::twse::LEVERAGED_LIMIT);
    }
    Some(PRICE_LIMIT)
}

/// Returns the codes in their first five trading days as of `today`, as
/// Python's `_first_five_codes` does from `tpex_ipo_no_limit` rows.
fn first_five_codes(rows: &[&Value], today: Date) -> HashSet<String> {
    let mut codes = HashSet::new();
    for row in rows {
        let Some(last) = crate::twse::roc_date(&field(row, "EndDateForStabilizationOperation"))
        else {
            continue;
        };
        if today <= last {
            codes.insert(field(row, "SecuritiesCompanyCode").trim().to_owned());
        }
    }
    codes
}

/// Returns the codes whose trading is suspended, as Python's
/// `_suspended_codes` does from `tpex_cmode` rows (the flag is a
/// full-width Y).
fn suspended_codes(rows: &[&Value]) -> HashSet<String> {
    rows.iter()
        .filter(|row| FLAGS.contains(&field(row, "SuspensionOfTrading").trim()))
        .map(|row| field(row, "SecuritiesCompanyCode").trim().to_owned())
        .collect()
}

/// Returns a company's English short name, as Python's `_english` does:
/// its `Symbol` with the HTML entities decoded and the full-width
/// padding stripped, or None.
fn english(company: &Value) -> Option<String> {
    let text = unescape(&or_field(company, "Symbol"))
        .trim_matches([' ', '\u{3000}'])
        .to_owned();
    name_or_none(&text).map(str::to_owned)
}

/// Builds the TPEx mainboard stock and ETF instruments of the `quotes`
/// universe, as Python's `parse_instruments` does. Returns the contract
/// bodies — the quoted universe first, then the suspended companies the
/// quotes drop — and the listing metadata per code (ETF listing dates are
/// not published here).
///
/// Args:
/// * `quotes`: `tpex_mainboard_quotes` rows (the trading universe).
/// * `companies`: `mopsfin_t187ap03_O` rows.
/// * `first_five`: `tpex_ipo_no_limit` rows.
/// * `modes`: `tpex_cmode` rows.
/// * `now_ms`: Fetch time.
///
/// Returns:
/// Instruments and listing metadata per code.
pub fn parse_instruments(
    quotes: &Value,
    companies: &Value,
    first_five: &Value,
    modes: &Value,
    now_ms: u64,
) -> Result<(Vec<Value>, HashMap<String, ListingMeta>), MarketError> {
    let quotes = table(quotes)?;
    let companies = table(companies)?;
    let first_five = table(first_five)?;
    let modes = table(modes)?;
    // Python's `dates.taipei_date(now_ms)`; a timestamp beyond the jiff
    // range has no Taipei date, and no report names one either.
    let today = XTAI.local_day(now_ms).unwrap_or(Date::MAX);
    // Python's by-code company dict, in file order: the last row of a
    // code wins, at the position of its first; the suspended-companies
    // pass iterates it.
    let mut by_company: Vec<(String, &Value)> = Vec::new();
    for row in companies {
        let code = field(row, "SecuritiesCompanyCode").trim().to_owned();
        match by_company.iter_mut().find(|(known, _)| *known == code) {
            Some((_, kept)) => *kept = row,
            None => by_company.push((code, row)),
        }
    }
    let no_limit = first_five_codes(&first_five, today);
    let suspended = suspended_codes(&modes);
    let mut bodies: Vec<Value> = Vec::new();
    let mut meta: HashMap<String, ListingMeta> = HashMap::new();
    for record in quotes {
        let code = field(record, "SecuritiesCompanyCode").trim().to_owned();
        let name = field(record, "CompanyName").trim().to_owned();
        let company = by_company
            .iter()
            .find(|(known, _)| *known == code)
            .map(|(_, row)| *row);
        let mut listed: Option<Date> = None;
        let (market_type, asset, limit, english) = if let Some(company) = company {
            listed = listing_date(&field(company, "DateOfListing"));
            let limit = if unlimited(record) {
                None
            } else {
                Some(PRICE_LIMIT)
            };
            (MarketType::Stock, "EQUITY", limit, english(company))
        } else if is_etf_code(&code) {
            (
                MarketType::Etf,
                etf_asset_class(&code, &name),
                etf_price_limit(&code, record),
                None,
            )
        } else {
            continue;
        };
        // A first-five-day listing has no price limit.
        let limit = if no_limit.contains(&code) {
            None
        } else {
            limit
        };
        let status = if suspended.contains(&code) {
            "HALTED"
        } else {
            "TRADING"
        };
        bodies.push(body(
            Venue::Tpex,
            LISTING_EXCHANGE,
            SOURCE,
            market_type,
            &code,
            asset,
            limit,
            status,
            if market_type == MarketType::Etf {
                &ETF_TICKS[..]
            } else {
                &STOCK_TICKS[..]
            },
            english.as_deref(),
            name_or_none(unescape(&name).trim()),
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
    // Suspended companies the quotes drop are listed as halted stocks,
    // as Python's second pass does.
    for (code, company) in &by_company {
        if meta.contains_key(code) || !suspended.contains(code) {
            continue;
        }
        let name = first_or(company, "CompanyAbbreviation", "CompanyName")
            .trim()
            .to_owned();
        let listed = listing_date(&field(company, "DateOfListing"));
        bodies.push(body(
            Venue::Tpex,
            LISTING_EXCHANGE,
            SOURCE,
            MarketType::Stock,
            code,
            "EQUITY",
            Some(PRICE_LIMIT),
            "HALTED",
            &STOCK_TICKS[..],
            english(company).as_deref(),
            name_or_none(unescape(&name).trim()),
            now_ms,
        ));
        meta.insert(
            code.clone(),
            ListingMeta {
                name,
                listed,
                etf: false,
            },
        );
    }
    Ok((bodies, meta))
}

/// Lists the TPEx mainboard stock and ETF universe.
pub struct TpexListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// OpenAPI origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl TpexListing {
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

impl VenueListing for TpexListing {
    /// Returns TPEx.
    fn venue(&self) -> Venue {
        Venue::Tpex
    }

    /// Fetches the four listing tables at once, as Python's
    /// `_load_instruments` gathers them, and parses the universe.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = |path: &str| format!("{}{path}", self.origin);
            let replies = futures_util::future::join_all([
                get_json(&self.client, &url("/v1/tpex_mainboard_quotes"), &[]),
                get_json(&self.client, &url("/v1/mopsfin_t187ap03_O"), &[]),
                get_json(&self.client, &url("/v1/tpex_ipo_no_limit"), &[]),
                get_json(&self.client, &url("/v1/tpex_cmode"), &[]),
            ])
            .await;
            // As `asyncio.gather`: the first failing reply fails the listing.
            let payloads: Vec<Value> = replies.into_iter().collect::<Result<_, _>>()?;
            let Ok([quotes, companies, first_five, modes]) = <[Value; 4]>::try_from(payloads)
            else {
                return Err(MarketError::Unavailable);
            };
            let now_ms = self.clock.now_ms();
            let (bodies, _) = parse_instruments(&quotes, &companies, &first_five, &modes, now_ms)?;
            Ok(super::unique(bodies))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};
    use crate::listings::twse::BOARD_LOT;
    use joseph_contracts::Instrument;
    use serde_json::json;

    /// 2026-11-18 10:00 Taipei, the Python test's first fetch time.
    const FIRST_NOW: u64 = 1_794_967_200_000;
    /// 2026-11-23 10:00 Taipei, the Python test's later fetch time.
    const LATER_NOW: u64 = 1_795_399_200_000;

    /// Loads a captured listing table from the fixtures.
    macro_rules! table {
        ($name:literal) => {
            serde_json::from_str(include_str!(concat!(
                "../../fixtures/tpex/",
                $name,
                ".json"
            )))
            .unwrap()
        };
    }

    /// Builds the Python `test_listing_rules_mark_halts_first_five_days_and_exclusions`
    /// vectors.
    fn rules_vectors() -> (Value, Value, Value, Value) {
        let quotes = json!([
            {"SecuritiesCompanyCode": "7848", "CompanyName": "騏億鑫"},
            {"SecuritiesCompanyCode": "6488", "CompanyName": "環球晶"},
            {"SecuritiesCompanyCode": "8349A", "CompanyName": "恒耀甲特"},
            {
                "SecuritiesCompanyCode": "00679B",
                "CompanyName": "元大美債20年",
                "NextLimitUp": "9999.95",
            },
        ]);
        let companies = json!([
            {"SecuritiesCompanyCode": "7848", "DateOfListing": "20261116"},
            {"SecuritiesCompanyCode": "6488", "DateOfListing": "bad"},
            {
                "SecuritiesCompanyCode": "8084",
                "CompanyAbbreviation": "巨虹",
                "DateOfListing": "20040308",
                "Symbol": "CHIP HOPE\u{3000}\u{3000}",
            },
            {"SecuritiesCompanyCode": "4804", "CompanyName": "大略"},
        ]);
        let first_five = json!([
            {
                "SecuritiesCompanyCode": "7848",
                "EndDateForStabilizationOperation": "1151120",
            },
            {"SecuritiesCompanyCode": "1", "EndDateForStabilizationOperation": ""},
        ]);
        let modes = json!([
            {"SecuritiesCompanyCode": "6488", "SuspensionOfTrading": ""},
            {"SecuritiesCompanyCode": "8084", "SuspensionOfTrading": "\u{ff39}"},
        ]);
        (quotes, companies, first_five, modes)
    }

    /// Marks the suspensions, lifts the first-five-day limits and drops
    /// the excluded codes, as the Python listing-rules test does.
    #[test]
    fn listing_rules_mark_halts_first_five_days_and_exclusions() {
        let (quotes, companies, first_five, modes) = rules_vectors();
        let (bodies, meta) =
            parse_instruments(&quotes, &companies, &first_five, &modes, FIRST_NOW).unwrap();
        let by_id: HashMap<&str, &Value> = bodies
            .iter()
            .map(|body| (body["instrument_id"].as_str().unwrap(), body))
            .collect();
        let mut ids: Vec<&str> = by_id.keys().copied().collect();
        ids.sort();
        assert_eq!(
            ids,
            [
                "tpex:etf:00679B",
                "tpex:stock:6488",
                "tpex:stock:7848",
                "tpex:stock:8084",
            ]
        );
        assert_eq!(by_id["tpex:stock:7848"]["price_limit_pct"], Value::Null);
        assert_eq!(by_id["tpex:stock:6488"]["price_limit_pct"], "10");
        assert_eq!(by_id["tpex:stock:6488"]["name"], Value::Null);
        let halted = by_id["tpex:stock:8084"];
        assert_eq!(halted["status"], "HALTED");
        assert_eq!(halted["name"], "CHIP HOPE");
        assert_eq!(halted["local_name"], "巨虹");
        assert_eq!(halted["listing_exchange"], "TPEx");
        assert_eq!(halted["calendar"], "XTAI");
        assert_eq!(halted["board_lot"], BOARD_LOT);
        assert_eq!(meta["7848"].listed, Some(Date::new(2026, 11, 16).unwrap()));
        assert_eq!(meta["8084"].listed, Some(Date::new(2004, 3, 8).unwrap()));
        assert_eq!(meta["6488"].listed, None);
        assert!(meta["00679B"].etf);
        // After the stabilization window the new listing carries its limit.
        let (later, _) = parse_instruments(
            &json!([{"SecuritiesCompanyCode": "7848", "CompanyName": "騏億鑫"}]),
            &companies,
            &first_five,
            &json!([]),
            LATER_NOW,
        )
        .unwrap();
        assert_eq!(later[0]["instrument_id"], "tpex:stock:7848");
        assert_eq!(later[0]["price_limit_pct"], "10");
    }

    /// Classifies B/D codes and bond names as bonds and reads the limits
    /// from the codes and the published sentinels, as the Python
    /// classes-and-limits test does.
    #[test]
    fn etf_classes_and_limits_follow_codes_and_published_limits() {
        assert_eq!(etf_asset_class("00679B", "元大美債20年"), "BOND");
        assert_eq!(etf_asset_class("00980D", "主動聯博投等入息"), "BOND");
        assert_eq!(etf_asset_class("00999", "示範公司債"), "BOND");
        assert_eq!(etf_asset_class("00980T", "平衡凱基美國TOP"), "EQUITY");
        assert_eq!(etf_asset_class("00998", "債股平衡"), "EQUITY");
        let unlimited = json!({"NextLimitUp": "9999.95", "NextLimitDown": "0.01"});
        let limited = json!({"NextLimitUp": "28.98", "NextLimitDown": "23.72"});
        assert_eq!(etf_price_limit("00679B", &unlimited), None);
        assert_eq!(etf_price_limit("006201", &limited), Some("10"));
        assert_eq!(etf_price_limit("00999L", &limited), Some("20"));
        assert_eq!(etf_price_limit("00999R", &limited), Some("10"));
        // The 2026-12 five-nines sentinel is unlimited too.
        assert_eq!(
            etf_price_limit("00679B", &json!({"NextLimitUp": "99999.95"})),
            None
        );
    }

    /// Reads the ETF codes the way the Python test does.
    #[test]
    fn etf_codes_follow_the_code_shapes() {
        assert!(is_etf_code("00679B") && is_etf_code("006201"));
        assert!(is_etf_code("00888"));
        for other in ["00687C", "00636K", "6488", "8349A", "020025", "0012345"] {
            assert!(!is_etf_code(other), "{other}");
        }
    }

    /// Lists the captured fixtures exactly like the Python parser does,
    /// against the committed golden of `fixtures/listings/tpex.json`.
    #[test]
    fn matches_python_goldens() {
        let (bodies, meta) = parse_instruments(
            &table!("mainboard_quotes"),
            &table!("t187ap03_O"),
            &table!("ipo_no_limit"),
            &table!("cmode"),
            NOW_MS,
        )
        .unwrap();
        let listed = crate::listings::unique(bodies);
        assert_matches(&listed, include_str!("../../fixtures/listings/tpex.json"));
        // The preferred share, the ETN and the foreign-currency counter
        // are not served; the suspended companies are, as halted stocks.
        assert!(!meta.contains_key("8349A"));
        assert!(!meta.contains_key("020025"));
        assert!(!meta.contains_key("00687C"));
        assert_eq!(meta["4804"].listed, Some(Date::new(2015, 12, 4).unwrap()));
        assert_eq!(meta["8084"].listed, Some(Date::new(2004, 3, 8).unwrap()));
        assert!(!meta["4804"].etf);
        assert_eq!(meta["7848"].listed, Some(Date::new(2026, 11, 16).unwrap()));
        let listed: HashMap<&str, &Value> = listed
            .iter()
            .map(|body| (body["instrument_id"].as_str().unwrap(), body))
            .collect();
        assert_eq!(listed["tpex:stock:4804"]["status"], "HALTED");
        assert_eq!(listed["tpex:stock:4804"]["name"], "Da Lue");
        assert_eq!(listed["tpex:stock:4804"]["local_name"], "大略-KY");
        assert_eq!(listed["tpex:stock:8084"]["status"], "HALTED");
        assert_eq!(listed["tpex:stock:8084"]["name"], "CHIP HOPE");
        // The bond ETFs are unlimited and the domestic ETF limited.
        assert_eq!(listed["tpex:etf:00679B"]["asset_class"], "BOND");
        assert_eq!(listed["tpex:etf:00679B"]["price_limit_pct"], Value::Null);
        assert_eq!(listed["tpex:etf:00679B"]["name"], Value::Null);
        assert_eq!(listed["tpex:etf:00980D"]["asset_class"], "BOND");
        assert_eq!(listed["tpex:etf:00888"]["price_limit_pct"], "10");
        // The new listing's stabilization ended before the fetch time.
        assert_eq!(listed["tpex:stock:7848"]["price_limit_pct"], "10");
        for body in listed.values() {
            let id = body["instrument_id"].as_str().unwrap();
            assert!(id.parse::<Instrument>().is_ok(), "{id}");
        }
    }
}
