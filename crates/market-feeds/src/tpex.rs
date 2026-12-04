// SPDX-License-Identifier: AGPL-3.0-only
//! Taipei Exchange (TPEx) mainboard daily reports and holiday schedule.
//!
//! Daily history comes from `/www/zh-tw/afterTrading/tradingStock?code=6488&
//! date=2026/11/01&response=json` (個股日成交資訊), one month per request:
//! ROC dates (`115/11/23`; the listing day is marked `106/01/17*`), volume in
//! thousands of shares and turnover in thousands of TWD, both rounded, and
//! raw prices. Months without data come back with `stat` `ok` and no rows.
//! The year's 開(休)市日期表 comes from `/www/zh-tw/bulletin/tradingDate`
//! as an HTML table; TPEx sessions are the XTAI sessions.
//! [TPEx OpenAPI](https://www.tpex.org.tw/openapi/)

use crate::twse::{number, roc_date};
use jiff::civil::{Date, Weekday};
use joseph_contracts::{Candle, FeedState, Source, Timeframe, Transport, Venue};
use joseph_market_core::{
    Series,
    calendar::XTAI,
    session_bars::{BarReceipt, BarValues, session_candle},
};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use serde_json::Value;
use std::collections::BTreeSet;

/// Provenance label of TPEx reports.
pub(crate) const REST: Source = Source::new(Venue::Tpex, Transport::Rest);
/// Path of the monthly per-security daily report.
pub(crate) const TRADING_STOCK_PATH: &str = "/www/zh-tw/afterTrading/tradingStock";
/// Path of the yearly trading-date schedule.
pub(crate) const SCHEDULE_PATH: &str = "/www/zh-tw/bulletin/tradingDate";
/// Marks of the listing day in a report's date cell.
const LISTING_MARKS: [char; 2] = ['*', '\u{ff0a}'];
/// Names of schedule rows that are sessions rather than closures.
const TRADING_DAY_MARKERS: [&str; 2] = ["開始交易", "最後交易"];

/// Returns the query of the `tradingStock` report of `code` for `year`/`month`.
pub(crate) fn month_query(code: &str, year: i16, month: i8) -> Vec<(&'static str, String)> {
    vec![
        ("code", code.to_owned()),
        ("date", format!("{year:04}/{month:02}/01")),
        ("response", "json".to_owned()),
    ]
}

/// Parses a `tradingStock` date cell `text` such as `115/11/23` or the
/// listing day `106/01/17*`; returns the date and whether it is marked.
pub(crate) fn trading_day(text: &str) -> Option<(Date, bool)> {
    let raw = text.trim();
    let marked = raw.ends_with(LISTING_MARKS);
    let day = roc_date(raw.trim_end_matches(|c: char| LISTING_MARKS.contains(&c) || c == ' '))?;
    Some((day, marked))
}

/// Converts one `tradingStock` month `payload` of `series` (a daily series)
/// to ascending daily candles at receipt time `now_ms`, with volume in shares
/// and turnover in TWD. Days without a trade, malformed rows and dates
/// outside the XTAI sessions are skipped; a `stat` other than `ok` gives no
/// rows. Also returns the listing day when the month marks one.
pub(crate) fn parse_trading_stock(
    payload: &Value,
    series: &Series,
    now_ms: u64,
) -> (Vec<Candle>, Option<Date>) {
    if !payload
        .get("stat")
        .and_then(Value::as_str)
        .is_some_and(|stat| stat.eq_ignore_ascii_case("ok"))
    {
        return (Vec::new(), None);
    }
    let thousand = Decimal::from(1_000);
    let mut out = Vec::new();
    let mut listed = None;
    let tables = payload.get("tables").and_then(Value::as_array);
    for table in tables.into_iter().flatten() {
        let rows = table.get("data").and_then(Value::as_array);
        for row in rows.into_iter().flatten() {
            let Some(cells) = row.as_array() else {
                continue;
            };
            let cell = |index: usize| cells.get(index).and_then(Value::as_str).unwrap_or("");
            let Some((day, first)) = trading_day(cell(0)) else {
                continue;
            };
            if first {
                listed = Some(day);
            }
            let prices: Option<Vec<Decimal>> = (3..=6).map(|index| number(cell(index))).collect();
            let (Some(prices), Some(volume)) = (prices, number(cell(1))) else {
                continue;
            };
            let Some(session) = XTAI.session(day) else {
                continue;
            };
            let mut values = BarValues::ohlcv(
                prices[0],
                prices[1],
                prices[2],
                prices[3],
                volume * thousand,
            );
            values.quote_turnover = number(cell(2)).map(|turnover| turnover * thousand);
            values.trade_count = number(cell(8)).and_then(|count| count.to_u64());
            let receipt = BarReceipt {
                source: REST,
                feed_state: FeedState::Live,
                now_ms,
                is_final: Some(session.close_ms <= now_ms),
            };
            if let Ok(candle) = session_candle(&XTAI, series, session.open_ms, values, receipt) {
                out.push(candle);
            }
        }
    }
    out.sort_by_key(|candle| candle.start_ms);
    (out, listed)
}

/// Returns the daily series of `instrument` used for report rows.
pub(crate) fn daily_series(instrument: &joseph_contracts::Instrument) -> Series {
    Series {
        instrument: instrument.clone(),
        timeframe: Timeframe::Day,
    }
}

/// Returns the cell texts of the table rows in `html`, with tags removed,
/// entities decoded and whitespace collapsed.
fn table_rows(html: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut rest = html;
    while let Some(open) = rest.find("<tr") {
        let after = &rest[open + 3..];
        let end = after.find("</tr>").unwrap_or(after.len());
        rows.push(cells(&after[..end]));
        rest = &after[end..];
    }
    rows
}

/// Returns the cell texts of the inner HTML `row` of one table row.
fn cells(row: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = row;
    loop {
        let next = [rest.find("<td"), rest.find("<th")]
            .into_iter()
            .flatten()
            .min();
        let Some(open) = next else {
            break;
        };
        let after = &rest[open + 3..];
        let Some(body_start) = after.find('>') else {
            break;
        };
        let body = &after[body_start + 1..];
        let end = [body.find("</td>"), body.find("</th>")]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(body.len());
        out.push(plain_text(&body[..end]));
        rest = &body[end..];
    }
    out
}

/// Strips the tags of `html`, decodes common entities and collapses spaces.
fn plain_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                text.push(' ');
            }
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let decoded = text
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Finds every `M月D日` in `text` as byte ranges with month and day.
fn date_marks(text: &str) -> Vec<(usize, usize, u32, u32)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut found = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let digits = |from: usize| {
            let mut to = from;
            while to < chars.len() && to - from < 2 && chars[to].1.is_ascii_digit() {
                to += 1;
            }
            to
        };
        let month_end = digits(index);
        let preceded = index > 0 && chars[index - 1].1.is_ascii_digit();
        if month_end > index && !preceded && chars.get(month_end).map(|c| c.1) == Some('月') {
            let day_end = digits(month_end + 1);
            if day_end > month_end + 1 && chars.get(day_end).map(|c| c.1) == Some('日') {
                let number = |from: usize, to: usize| {
                    chars[from..to]
                        .iter()
                        .fold(0, |acc, (_, c)| acc * 10 + c.to_digit(10).unwrap_or(0))
                };
                let start = chars[index].0;
                let end = chars
                    .get(day_end + 1)
                    .map_or(text.len(), |(offset, _)| *offset);
                found.push((
                    start,
                    end,
                    number(index, month_end),
                    number(month_end + 1, day_end),
                ));
                index = day_end + 1;
                continue;
            }
        }
        index += 1;
    }
    found
}

/// Returns the valid dates of `year` named as `M月D日` in `text`.
fn dates(text: &str, year: i16) -> Vec<Date> {
    date_marks(text)
        .into_iter()
        .filter_map(|(_, _, month, day)| {
            Date::new(year, i8::try_from(month).ok()?, i8::try_from(day).ok()?).ok()
        })
        .collect()
}

/// Returns whether `cell` holds dates and nothing but separators.
fn only_dates(cell: &str) -> bool {
    let marks = date_marks(cell);
    if marks.is_empty() {
        return false;
    }
    let mut cursor = 0;
    let mut rest = String::new();
    for (start, end, _, _) in marks {
        rest.push_str(&cell[cursor..start]);
        cursor = end;
    }
    rest.push_str(&cell[cursor..]);
    rest.chars().all(|c| matches!(c, ' ' | '、' | ','))
}

/// Selects the future weekday stock-market closures of `year` from a TPEx
/// `tradingDate` `payload`, on or after `today`. Holiday rows are closures
/// (a cell may list several dates; continuation rows carry only dates);
/// first and last trading days are sessions; bond-system rows are skipped;
/// the stock system's last-trading-day row names the following no-trading
/// days in its description.
pub(crate) fn schedule_closures(payload: &Value, year: i16, today: Date) -> BTreeSet<Date> {
    let html = payload
        .get("data")
        .and_then(|data| data.get("html"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut closures = BTreeSet::new();
    let mut sessions = BTreeSet::new();
    for cells in table_rows(html) {
        let Some(at) = cells.iter().position(|cell| only_dates(cell)) else {
            continue;
        };
        let name = if at > 0 { cells[0].as_str() } else { "" };
        let description = if cells.len() > at + 2 {
            cells[cells.len() - 1].as_str()
        } else {
            ""
        };
        let days = dates(&cells[at], year);
        if name.contains("債券") {
            continue;
        }
        if TRADING_DAY_MARKERS
            .iter()
            .any(|marker| name.contains(marker))
        {
            sessions.extend(days);
            if name.contains("股票") && description.contains("無交易") {
                let before = description.split("無交易").next().unwrap_or("");
                closures.extend(dates(before, year));
            }
            continue;
        }
        closures.extend(days);
    }
    closures
        .difference(&sessions)
        .copied()
        .filter(|day| {
            *day >= today && !matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Parses the TPEx fixture `name` as JSON.
    fn fixture(name: &str) -> Value {
        let text = match name {
            "trading_date_2026" => {
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/tpex/trading_date_2026.json"
                )
            }
            "trading_stock_6488" => {
                include_str!(
                    "../../../joseph-market-engine/fixtures/venues/tpex/trading_stock_6488.json"
                )
            }
            "trading_stock_00679B" => include_str!(
                "../../../joseph-market-engine/fixtures/venues/tpex/trading_stock_00679B.json"
            ),
            _ => include_str!(
                "../../../joseph-market-engine/fixtures/venues/tpex/trading_stock_00679B_201701.json"
            ),
        };
        serde_json::from_str(text).unwrap()
    }

    /// Parses a date literal `text`.
    fn date(text: &str) -> Date {
        text.parse().unwrap()
    }

    /// Wraps the table rows `rows` as a `tradingDate` payload.
    fn schedule(rows: &str) -> Value {
        json!({"stat": "ok", "data": {"html": format!("<table>{rows}</table>")}})
    }

    /// Returns UTC epoch milliseconds of Taipei wall time `text`.
    fn tpe(text: &str) -> u64 {
        let stamp: jiff::Timestamp = format!("{text}+08:00").parse().unwrap();
        u64::try_from(stamp.as_millisecond()).unwrap()
    }

    /// Bond-system rows are skipped; the stock row names no-trading days.
    #[test]
    fn schedule_closures_read_stock_rows_only() {
        let payload = fixture("trading_date_2026");
        let closures = schedule_closures(&payload, 2026, date("2026-01-01"));
        assert!(!closures.contains(&date("2026-02-10")), "bond last day");
        assert!(!closures.contains(&date("2026-02-11")), "stock last day");
        assert!(closures.contains(&date("2026-02-12")) && closures.contains(&date("2026-02-13")));
        assert!(closures.contains(&date("2026-02-20")), "multi-date cell");
        assert!(closures.contains(&date("2026-10-26")), "continuation row");
        assert!(!closures.contains(&date("2026-01-02")), "開始交易");
        assert!(
            closures
                .iter()
                .all(|day| !matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday))
        );
        let late = schedule_closures(&payload, 2026, date("2026-12-01"));
        assert_eq!(late, BTreeSet::from([date("2026-12-25")]));
        assert!(schedule_closures(&json!({"stat": "none"}), 2028, Date::MIN).is_empty());
        let odd = schedule(
            "<tr><td>x</td><td>2月30日</td><td>一</td><td>y</td></tr>\
             <tr><td>紀念日</td><td>3月3日</td><td>五</td></tr>",
        );
        assert_eq!(
            schedule_closures(&odd, 2028, Date::MIN),
            BTreeSet::from([date("2028-03-03")])
        );
    }

    /// Thousands scale to shares and TWD, bad rows are skipped and `*`
    /// marks the listing day.
    #[test]
    fn trading_stock_rows_scale_and_skip_bad_rows() {
        let series = daily_series(&"tpex:stock:6488".parse().unwrap());
        let payload = json!({"stat": "ok", "tables": [{"data": [
            ["115/11/23", "12,123", "5,356,199", "410.50", "471.00", "410.50", "460.50", "19.00", "16,986"],
            ["115/11/20", "0", "0", "--", "--", "--", "--", "", "0"],
            ["bad", "1", "1", "1", "1", "1", "1", "", "1"],
            ["115/11/22", "1", "1", "1", "1", "1", "1", "", "1"]
        ]}]});
        let (bars, listed) = parse_trading_stock(&payload, &series, tpe("2026-11-23T16:00"));
        assert!(listed.is_none());
        assert_eq!(bars.len(), 1, "11/22 is a Sunday");
        let bar = &bars[0];
        assert_eq!(bar.base_volume, Decimal::from(12_123_000));
        assert_eq!(bar.quote_turnover, Some(Decimal::from(5_356_199_000_u64)));
        assert_eq!(bar.trade_count, Some(16_986));
        assert!(bar.is_final);
        assert_eq!(bar.start_ms, tpe("2026-11-23T09:00"));
        assert_eq!(bar.end_ms, tpe("2026-11-23T13:30"));
        assert_eq!(bar.source.to_string(), "tpex.rest");
        assert!(
            parse_trading_stock(&json!({"stat": "error"}), &series, 0)
                .0
                .is_empty()
        );
        let (first_month, first) = parse_trading_stock(
            &fixture("trading_stock_00679B_201701"),
            &series,
            tpe("2026-11-23T00:00"),
        );
        assert_eq!(first, Some(date("2017-01-17")));
        assert_eq!(first_month[0].base_volume, Decimal::from(928_000));
        assert_eq!(
            trading_day("106/01/17\u{ff0a}"),
            Some((date("2017-01-17"), true))
        );
        assert_eq!(trading_day("x"), None);
    }

    /// Parses the recorded November 2026 reports of a stock and a bond ETF.
    #[test]
    fn parses_recorded_months() {
        let now = tpe("2026-11-23T16:17");
        let stock = daily_series(&"tpex:stock:6488".parse().unwrap());
        let (bars, _) = parse_trading_stock(&fixture("trading_stock_6488"), &stock, now);
        let first = &bars[0];
        assert_eq!(first.start_ms, tpe("2026-11-02T09:00"));
        assert_eq!(
            (first.open, first.high, first.low, first.close),
            (
                Decimal::from(740),
                Decimal::from(770),
                Decimal::from(731),
                Decimal::from(760)
            )
        );
        assert_eq!(first.base_volume, Decimal::from(10_402_000));
        assert_eq!(first.trade_count, Some(22_796));
        assert!(
            bars.windows(2)
                .all(|pair| pair[0].start_ms < pair[1].start_ms)
        );
        assert!(bars.iter().all(|bar| bar.is_final));
        let bond = daily_series(&"tpex:etf:00679B".parse().unwrap());
        let (etf, _) = parse_trading_stock(&fixture("trading_stock_00679B"), &bond, now);
        assert!(!etf.is_empty());
        assert_eq!(month_query("6488", 2026, 9)[1].1, "2026/09/01");
    }
}
