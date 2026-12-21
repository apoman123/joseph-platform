// SPDX-License-Identifier: MIT
//! Alpaca option chains and unusual-activity screens for US
//! underlyings: the port of the Python service's
//! `market_data/adapters/alpaca/options.py`.
//!
//! The chain endpoint (`/v1beta1/options/snapshots/{underlying}`) serves
//! the latest trade, quote, daily bar, implied volatility and greeks of
//! every contract of an underlying; the Trading API's contract master
//! list (`/v2/options/contracts`) adds the open interest and the
//! expiration dates. `option_chain` returns one expiry's calls and puts
//! in the shape TradingMCP's `get_options_chain` published;
//! `unusual_options_activity` ranks contracts by today's volume over
//! standing open interest. Contracts whose open interest Alpaca does
//! not publish are left out of the ranking (a ratio against an unknown
//! OI is noise) but still count towards the aggregate volumes; the
//! in-the-money flag is computed from the underlying's last price
//! because Alpaca publishes none.

use super::alpaca::{AlpacaHttp, OPTION_FEED, ProviderError, SOURCE};
use super::models::{ActivityFilter, ActivityRow, ContractRow, OptionChain, UnusualActivity};
use super::num::{change_pct, opt_dec, py_falsy, py_list_repr, py_str, py_str_or, round_f64};
use super::us_markets::UsMarketsService;
use crate::api::error::V1Error;
use jiff::civil::Date;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde_json::{Map, Value};
use std::{cmp::Ordering, collections::BTreeSet, str::FromStr};

/// Option chain snapshots of one underlying (Market Data API).
pub const CHAIN_PATH: &str = "/v1beta1/options/snapshots";
/// Contract master list with open interest (Trading API).
pub const CONTRACTS_PATH: &str = "/v2/options/contracts";
/// Snapshots per chain page (the endpoint maximum).
const CHAIN_PAGE_LIMIT: i64 = 1000;
/// Contracts per master-list page.
const CONTRACTS_PAGE_LIMIT: i64 = 10_000;
/// Pages per paged read (matches `constants.MAX_PAGES`).
const MAX_PAGES: usize = 20;
/// Days ahead the contract master list is read for.
const EXPIRY_HORIZON_DAYS: i64 = 400;

/// Parses an OCC option symbol into expiry, side and strike (the Python
/// `parse_contract_symbol`): `SPY261216C00600000` becomes
/// `(2026-12-16, "call", 600)`.
pub fn parse_contract_symbol(symbol: &str) -> Option<(Date, &'static str, Decimal)> {
    let text = symbol.trim().to_uppercase();
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut letters = 0;
    while index < bytes.len() && bytes[index].is_ascii_uppercase() && letters < 6 {
        index += 1;
        letters += 1;
    }
    if letters == 0 {
        return None;
    }
    let digits = bytes.get(index..index + 6)?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    index += 6;
    let side = match bytes.get(index)? {
        b'C' => "call",
        b'P' => "put",
        _ => return None,
    };
    index += 1;
    let strike_digits = bytes.get(index..)?;
    if strike_digits.len() != 8 || !strike_digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let number = |slice: &[u8]| -> u32 {
        slice
            .iter()
            .fold(0u32, |acc, byte| acc * 10 + u32::from(byte - b'0'))
    };
    let year = 2000 + number(&digits[0..2]) as i16;
    let month = number(&digits[2..4]) as i8;
    let day = number(&digits[4..6]) as i8;
    if !valid_calendar_date(year, month, day) {
        return None;
    }
    let strike = Decimal::from(i64::from(number(strike_digits))) / Decimal::from(1000);
    Some((jiff::civil::date(year, month, day), side, strike))
}

/// Returns whether `year`-`month`-`day` is a real calendar date.
fn valid_calendar_date(year: i16, month: i8, day: i8) -> bool {
    if !(1..=12).contains(&month) || day < 1 {
        return false;
    }
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap { 29 } else { 28 }
        }
    };
    i8::try_from(days).is_ok_and(|last| day <= last)
}

/// The sort key ordering contract rows by strike, strikeless last (the
/// Python `_strike_key`); Python's sort is stable like Rust's.
fn strike_order(left: Option<f64>, right: Option<f64>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left.partial_cmp(&right).unwrap_or(Ordering::Equal),
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

/// The ranking key: ratio, then volume, then symbol descending (the
/// Python `_activity_key`).
fn activity_order(left: &ActivityRow, right: &ActivityRow) -> Ordering {
    right
        .v_oi_ratio
        .partial_cmp(&left.v_oi_ratio)
        .unwrap_or(Ordering::Equal)
        .then(right.volume.cmp(&left.volume))
        .then(left.contract_symbol.cmp(&right.contract_symbol))
}

/// Reads the object of a snapshot section, treating anything else as
/// absent (the Python `snapshot.get(key) or {}`).
fn section(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// Flattens one chain snapshot into the public contract shape (the
/// Python `_contract_row`).
fn contract_row(
    symbol: &str,
    snapshot: &Value,
    master: Option<&Value>,
    spot: Option<Decimal>,
) -> ContractRow {
    let parsed = parse_contract_symbol(symbol);
    let (expiry, side, strike) = match parsed {
        Some((expiry, side, strike)) => (Some(expiry), side.to_owned(), Some(strike)),
        None => {
            let row = master.and_then(Value::as_object);
            let raw_expiry = py_str_or(row.and_then(|row| row.get("expiration_date")), "");
            let expiry: Option<Date> = if raw_expiry.is_empty() {
                None
            } else {
                Date::from_str(&raw_expiry).ok()
            };
            let side = py_str_or(row.and_then(|row| row.get("type")), "");
            let strike = opt_dec(row.and_then(|row| row.get("strike_price")));
            (expiry, side, strike)
        }
    };
    let trade = section(snapshot.get("latestTrade"));
    let quote = section(snapshot.get("latestQuote"));
    let daily = section(snapshot.get("dailyBar"));
    let open_interest = opt_dec(master.and_then(|master| master.get("open_interest")));
    let rounded_strike = round_f64(strike, 2);
    let in_the_money = match (spot, strike) {
        (Some(spot), Some(strike)) if spot != Decimal::ZERO => match side.as_str() {
            "call" => Some(strike < spot),
            "put" => Some(strike > spot),
            _ => None,
        },
        _ => None,
    };
    ContractRow {
        contract_symbol: symbol.to_owned(),
        side,
        strike: rounded_strike,
        last_price: round_f64(trade.and_then(|trade| opt_dec(trade.get("p"))), 2),
        bid: round_f64(quote.and_then(|quote| quote_price(quote.get("bp"))), 2),
        ask: round_f64(quote.and_then(|quote| quote_price(quote.get("ap"))), 2),
        volume: daily
            .and_then(|daily| opt_dec(daily.get("v")))
            .and_then(|volume| volume.trunc().to_i64())
            .unwrap_or(0),
        open_interest: open_interest.and_then(|interest| interest.trunc().to_i64()),
        implied_volatility: round_f64(opt_dec(snapshot.get("impliedVolatility")), 4),
        in_the_money,
        expiration: expiry.map(|expiry| expiry.to_string()),
    }
}

/// Parses a quote price, treating the feed's zero as absent (the Python
/// `_quote_price`).
fn quote_price(value: Option<&Value>) -> Option<Decimal> {
    let parsed = opt_dec(value)?;
    (parsed > Decimal::ZERO).then_some(parsed)
}

/// Pages the chain endpoint into one mapping keyed by contract (the
/// Python `_chain_snapshots`).
async fn chain_snapshots(
    http: &dyn AlpacaHttp,
    underlying: &str,
    expiry: &str,
) -> Result<std::collections::BTreeMap<String, Value>, ProviderError> {
    let mut out = std::collections::BTreeMap::new();
    let mut token: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut query = vec![
            ("feed".to_owned(), OPTION_FEED.to_owned()),
            ("limit".to_owned(), CHAIN_PAGE_LIMIT.to_string()),
            ("expiration_date".to_owned(), expiry.to_owned()),
        ];
        if let Some(token) = token.as_ref().filter(|token| !token.is_empty()) {
            query.push(("page_token".to_owned(), token.clone()));
        }
        let path = format!("{CHAIN_PATH}/{underlying}");
        let payload = http.data_get(&path, &query).await?;
        if let Some(snapshots) = payload.get("snapshots").and_then(Value::as_object) {
            for (contract, snapshot) in snapshots {
                out.insert(contract.clone(), snapshot.clone());
            }
        }
        token = payload
            .get("next_page_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_owned);
        if token.is_none() {
            break;
        }
    }
    Ok(out)
}

/// Reads the active contracts of an underlying from the master list
/// (the Python `_contract_rows`).
async fn contract_rows(
    http: &dyn AlpacaHttp,
    underlying: &str,
    day: Date,
) -> Result<(std::collections::HashMap<String, Value>, Vec<String>), V1Error> {
    let mut rows = std::collections::HashMap::new();
    let mut expiries = BTreeSet::new();
    let horizon = day
        .checked_add(jiff::Span::new().days(EXPIRY_HORIZON_DAYS))
        .map_err(|_| {
            V1Error::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "VENUE_UNAVAILABLE",
                "the option expiration horizon overflows the calendar",
                true,
            )
        })?;
    let mut token: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut query = vec![
            ("underlying_symbols".to_owned(), underlying.to_owned()),
            ("status".to_owned(), "active".to_owned()),
            ("expiration_date_gte".to_owned(), day.to_string()),
            ("expiration_date_lte".to_owned(), horizon.to_string()),
            ("limit".to_owned(), CONTRACTS_PAGE_LIMIT.to_string()),
        ];
        if let Some(token) = token.as_ref().filter(|token| !token.is_empty()) {
            query.push(("page_token".to_owned(), token.clone()));
        }
        let payload = match http.trading_get(CONTRACTS_PATH, &query).await {
            Ok(payload) => payload,
            // A key or plan rejection names the credentials (ported).
            Err(ProviderError::Http { status, .. }) if status == 401 || status == 403 => {
                return Err(V1Error::new(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "VENUE_UNAVAILABLE",
                    format!(
                        "alpaca rejected {CONTRACTS_PATH} with HTTP {status}: \
check the Alpaca keys and that the account may read option contracts"
                    ),
                    false,
                ));
            }
            Err(err) => return Err(err.to_v1()),
        };
        if let Some(contract_list) = payload.get("option_contracts").and_then(Value::as_array) {
            for row in contract_list {
                let Some(row) = row.as_object() else {
                    continue;
                };
                let symbol = py_str_or(row.get("symbol"), "");
                if !symbol.is_empty() {
                    rows.insert(symbol.clone(), Value::Object(row.clone()));
                }
                let expiry = row
                    .get("expiration_date")
                    .filter(|expiry| !py_falsy(expiry))
                    .map(py_str);
                if let Some(expiry) = expiry {
                    expiries.insert(expiry);
                }
            }
        }
        token = payload
            .get("next_page_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_owned);
        if token.is_none() {
            break;
        }
    }
    Ok((rows, expiries.into_iter().collect()))
}

/// Reads the underlying's last price and previous daily close (the
/// Python `_underlying_prices`).
async fn underlying_prices(
    http: &dyn AlpacaHttp,
    service: &UsMarketsService,
    symbol: &str,
) -> Result<(Option<Decimal>, Option<Decimal>), ProviderError> {
    let payload = http
        .data_get(
            "/v2/stocks/snapshots",
            &[
                ("symbols".to_owned(), symbol.to_owned()),
                ("feed".to_owned(), service.underlying_feed().to_owned()),
            ],
        )
        .await?;
    let body = if payload
        .as_object()
        .is_some_and(|body| body.contains_key("snapshots"))
    {
        payload.get("snapshots").unwrap_or(&payload)
    } else {
        &payload
    };
    let row = body.get(symbol).and_then(Value::as_object);
    let last = row
        .and_then(|row| row.get("latestTrade"))
        .and_then(|trade| opt_dec(trade.get("p")));
    let previous = row
        .and_then(|row| row.get("prevDailyBar"))
        .and_then(|bar| opt_dec(bar.get("c")));
    Ok((last, previous))
}

impl UsMarketsService {
    /// Returns one expiry's calls and puts of an underlying (the Python
    /// `option_chain`).
    ///
    /// # Errors
    ///
    /// Returns 404 for an underlying or expiry without contracts and
    /// the provider failures of the Alpaca reads as 503/429.
    pub async fn option_chain(
        &self,
        symbol: &str,
        expiry: Option<&str>,
    ) -> Result<OptionChain, V1Error> {
        let underlying = symbol.trim().to_uppercase();
        let today = self.today();
        let (master, expiries) = contract_rows(self.http.as_ref(), &underlying, today).await?;
        if expiries.is_empty() {
            return Err(V1Error::not_found(format!(
                "no active option contracts for {underlying}"
            )));
        }
        let requested = match expiry {
            None => expiries[0].clone(),
            Some(expiry) => {
                let requested = expiry.trim().to_owned();
                if !expiries.contains(&requested) {
                    return Err(V1Error::not_found(format!(
                        "expiry {requested} not available for {underlying}; \
the nearest is {}",
                        expiries[0]
                    )));
                }
                requested
            }
        };
        let (price, previous) = underlying_prices(self.http.as_ref(), self, &underlying)
            .await
            .map_err(|err| err.to_v1())?;
        let snapshots = chain_snapshots(self.http.as_ref(), &underlying, &requested)
            .await
            .map_err(|err| err.to_v1())?;
        let mut calls: Vec<ContractRow> = Vec::new();
        let mut puts: Vec<ContractRow> = Vec::new();
        for (contract, snapshot) in &snapshots {
            let row = contract_row(contract, snapshot, master.get(contract), price);
            if row.side == "call" {
                calls.push(row);
            } else {
                puts.push(row);
            }
        }
        calls.sort_by(|left, right| strike_order(left.strike, right.strike));
        puts.sort_by(|left, right| strike_order(left.strike, right.strike));
        let note = (calls.is_empty() && puts.is_empty())
            .then(|| "no contracts returned for this expiry".to_owned());
        Ok(OptionChain {
            symbol: underlying,
            underlying_price: round_f64(price, 2),
            underlying_change_pct: change_pct(price, previous),
            requested_expiry: requested,
            available_expiries: expiries,
            call_count: calls.len(),
            put_count: puts.len(),
            calls,
            puts,
            source: SOURCE.to_owned(),
            note,
        })
    }

    /// Ranks contracts by today's volume over standing open interest
    /// (the Python `unusual_options_activity`).
    ///
    /// # Errors
    ///
    /// Returns 404 for an underlying without contracts, 422
    /// `MISSING_DATA` when no scanned expiry returned any contract and
    /// the provider failures of the Alpaca reads as 503/429.
    pub async fn unusual_activity(
        &self,
        symbol: &str,
        top_n: i64,
        min_volume: i64,
        expiries: i64,
    ) -> Result<UnusualActivity, V1Error> {
        let underlying = symbol.trim().to_uppercase();
        let today = self.today();
        let (master, all_expiries) = contract_rows(self.http.as_ref(), &underlying, today).await?;
        if all_expiries.is_empty() {
            return Err(V1Error::not_found(format!(
                "no active option contracts for {underlying}"
            )));
        }
        let scan: Vec<String> = all_expiries
            .into_iter()
            .take(usize::try_from(expiries.max(1)).unwrap_or(usize::MAX))
            .collect();
        let (price, _previous) = underlying_prices(self.http.as_ref(), self, &underlying)
            .await
            .map_err(|err| err.to_v1())?;
        let mut fetched: Vec<String> = Vec::new();
        let mut rows: Vec<ContractRow> = Vec::new();
        for expiry in &scan {
            // A broken expiry is skipped, never failing the whole call.
            let snapshots = match chain_snapshots(self.http.as_ref(), &underlying, expiry).await {
                Ok(snapshots) => snapshots,
                Err(_) => continue,
            };
            fetched.push(expiry.clone());
            for (contract, snapshot) in &snapshots {
                rows.push(contract_row(
                    contract,
                    snapshot,
                    master.get(contract),
                    price,
                ));
            }
        }
        if rows.is_empty() {
            return Err(V1Error::missing_data(format!(
                "no option contracts returned across {underlying} expiries {}",
                py_list_repr(&scan)
            )));
        }
        let total_call: i64 = rows
            .iter()
            .filter(|row| row.side == "call")
            .map(|row| row.volume)
            .sum();
        let total_put: i64 = rows
            .iter()
            .filter(|row| row.side != "call")
            .map(|row| row.volume)
            .sum();
        let mut ranked: Vec<ActivityRow> = Vec::new();
        for row in &rows {
            if row.volume < min_volume {
                continue;
            }
            let Some(open_interest) = row.open_interest else {
                continue;
            };
            let moneyness = match (price, row.strike) {
                (Some(price), Some(strike)) if price != Decimal::ZERO => {
                    Decimal::from_str(&strike.to_string())
                        .ok()
                        .and_then(|strike| change_pct(Some(strike), Some(price)))
                }
                _ => None,
            };
            ranked.push(ActivityRow {
                contract_symbol: row.contract_symbol.clone(),
                side: row.side.clone(),
                strike: row.strike,
                expiration: row.expiration.clone(),
                volume: row.volume,
                open_interest,
                v_oi_ratio: round_f64(
                    Some(Decimal::from(row.volume) / Decimal::from(open_interest.max(1))),
                    2,
                )
                .unwrap_or(0.0),
                last_price: row.last_price,
                implied_volatility: row.implied_volatility,
                in_the_money: row.in_the_money,
                strike_vs_spot_pct: moneyness,
            });
        }
        ranked.sort_by(activity_order);
        let put_call_volume_ratio = (total_call > 0).then(|| {
            round_f64(
                Some(Decimal::from(total_put) / Decimal::from(total_call)),
                2,
            )
            .unwrap_or(0.0)
        });
        let expiries_checked = fetched.len();
        Ok(UnusualActivity {
            symbol: underlying,
            underlying_price: round_f64(price, 2),
            expiries_scanned: fetched,
            total_call_volume: total_call,
            total_put_volume: total_put,
            put_call_volume_ratio,
            filter: ActivityFilter {
                min_volume,
                top_n,
                expiries_checked,
            },
            unusual: ranked
                .into_iter()
                .take(usize::try_from(top_n.max(1)).unwrap_or(usize::MAX))
                .collect(),
            source: SOURCE.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mirrors the Python OCC symbol parsing.
    #[test]
    fn parses_occ_symbols() {
        let (expiry, side, strike) = parse_contract_symbol("SPY261216C00600000").unwrap();
        assert_eq!(expiry.to_string(), "2026-12-16");
        assert_eq!(side, "call");
        assert_eq!(strike, Decimal::new(600000, 3));
        let (_, side, strike) = parse_contract_symbol("spy261216p00680000").unwrap();
        assert_eq!(side, "put");
        assert_eq!(strike, Decimal::new(68000, 2));
        assert!(parse_contract_symbol("SPY260230C00600000").is_none());
        assert!(parse_contract_symbol("AAPL").is_none());
        assert!(parse_contract_symbol("SPY261216X00600000").is_none());
        assert!(parse_contract_symbol("TOOLONGSYMBOL261216C00600000").is_none());
    }

    /// Orders strikeless contracts last, the Python way.
    #[test]
    fn orders_strikes() {
        assert_eq!(strike_order(Some(550.0), Some(690.0)), Ordering::Less);
        assert_eq!(strike_order(None, Some(1.0)), Ordering::Greater);
        assert_eq!(strike_order(Some(1.0), None), Ordering::Less);
    }
}
