// SPDX-License-Identifier: MIT
//! The operator-supplied S&P 500 membership and classification file, ported
//! from the Python adapter `market_data/adapters/licensed_sp500.py`.
//!
//! The file is a bounded UTF-8 CSV of constituents with symbol, name,
//! exchange, sector and an optional industry and positive USD market
//! capitalization. Any problem is the one unavailable message; no quote or
//! return data is imported.

use super::cache::HeatmapError;
use futures_util::future::BoxFuture;
use rust_decimal::Decimal;
use std::{path::PathBuf, str::FromStr, sync::LazyLock};
use tokio::io::AsyncReadExt;

/// Longest licensed membership file accepted, in bytes (`_MAX_BYTES`).
const MAX_BYTES: u64 = 1_048_576;
/// Most constituents accepted from the licensed file (`_MAX_MEMBERS`).
const MAX_MEMBERS: usize = 550;
/// Longest name, sector or industry text accepted (`MAX_TEXT`).
const MAX_TEXT: usize = 160;
/// Largest licensed market capitalization accepted, in USD (`10**18`).
static MAX_CAP: LazyLock<Decimal> =
    LazyLock::new(|| Decimal::from_i128_with_scale(1_000_000_000_000_000_000, 0));
/// The membership columns the licensed file must carry (`_FIELDS`).
const REQUIRED_FIELDS: [&str; 4] = ["Symbol", "Name", "Exchange", "Sector"];
/// The exchanges the licensed membership accepts, lower-cased, mapped to
/// the display name the tiles carry (`us_equities.EXCHANGES`).
const EXCHANGES: [(&str, &str); 3] = [
    ("nasdaq", "Nasdaq"),
    ("nyse", "NYSE"),
    ("amex", "NYSE American"),
];
/// The message of every licensed-file failure, as the Python adapter.
const LICENSED_UNAVAILABLE: &str = "licensed S&P 500 membership file is unavailable or invalid";

/// One US equity metadata row without quote data (Python's
/// `us_equities.ScreenerRow` reduced to the fields the heatmap reads).
#[derive(Clone, Debug, PartialEq)]
pub struct MemberRow {
    /// Ticker in exchange form, e.g. `BRK.B`.
    pub symbol: String,
    /// Company name.
    pub name: String,
    /// Listing exchange display name, e.g. `Nasdaq`.
    pub exchange: String,
    /// Screener sector.
    pub sector: String,
    /// Screener industry, or None when blank.
    pub industry: Option<String>,
    /// Delayed last sale; the licensed file never carries it.
    pub last: Option<Decimal>,
    /// Delayed change from the previous close; never carried.
    pub change_pct: Option<Decimal>,
    /// Delayed session volume; never carried.
    pub volume: Option<Decimal>,
    /// Market capitalization in USD, or None when not positive.
    pub market_cap: Option<Decimal>,
}

/// Returns the current constituent metadata rows of one configured file
/// (Python's `MembershipPort[ScreenerRow]`).
pub trait Sp500Members: Send + Sync {
    /// Loads the current membership within the file size limit.
    fn members(&self) -> BoxFuture<'_, Result<Vec<MemberRow>, HeatmapError>>;
}

/// The operator-licensed S&P 500 membership file, read on every refresh
/// like the Python `LicensedSp500`.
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

impl Sp500Members for LicensedSp500 {
    /// Loads the current membership within the file size limit; any
    /// problem is the one unavailable message of the Python adapter.
    fn members(&self) -> BoxFuture<'_, Result<Vec<MemberRow>, HeatmapError>> {
        Box::pin(async move {
            let file = tokio::fs::File::open(&self.path)
                .await
                .map_err(|_| unavailable())?;
            // Python reads at most one byte past the limit, so an oversized
            // file is named without loading all of it.
            let mut data = Vec::new();
            let mut limited = file.take(MAX_BYTES + 1);
            limited
                .read_to_end(&mut data)
                .await
                .map_err(|_| unavailable())?;
            parse_members(&data)
        })
    }
}

/// Parses a constituent CSV read up to one byte past the size limit the
/// way the Python adapter does: bounded size, UTF-8 with an optional byte
/// order mark, the four required columns without duplicates, and unique
/// valid members in file order.
pub fn parse_members(data: &[u8]) -> Result<Vec<MemberRow>, HeatmapError> {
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
    let mut unique: Vec<&String> = header.iter().collect();
    let count = unique.len();
    unique.sort_unstable();
    unique.dedup();
    if unique.len() != count {
        return Err(unavailable());
    }
    let column = |name: &str| {
        header
            .iter()
            .position(|field| field == name)
            .map(|index| index + 1)
    };
    let (symbol_col, name_col, exchange_col, sector_col) = (
        column("Symbol").ok_or_else(unavailable)?,
        column("Name").ok_or_else(unavailable)?,
        column("Exchange").ok_or_else(unavailable)?,
        column("Sector").ok_or_else(unavailable)?,
    );
    let optional = |name: &str| column(name).unwrap_or(usize::MAX);
    let (industry_col, cap_col) = (optional("Industry"), optional("Market Cap USD"));
    let mut members: Vec<MemberRow> = Vec::new();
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
            match parse_cap(&cap_text) {
                Ok(value) => Some(value),
                Err(()) => return Err(unavailable()),
            }
        };
        if !valid_symbol(&symbol)
            || name.is_empty()
            || !EXCHANGES.iter().any(|(token, _)| *token == exchange)
            || sector.is_empty()
            || [
                name.chars().count(),
                sector.chars().count(),
                industry.chars().count(),
            ]
            .into_iter()
            .max()
            .is_none_or(|longest| longest > MAX_TEXT)
            || cap.is_some_and(|cap| {
                !(cap.is_sign_positive() && cap > Decimal::ZERO && cap < *MAX_CAP)
            })
            || members.iter().any(|seen| seen.symbol == symbol)
            || members.len() >= MAX_MEMBERS
        {
            return Err(unavailable());
        }
        members.push(MemberRow {
            symbol: symbol.clone(),
            name,
            exchange: EXCHANGES
                .iter()
                .find(|(token, _)| *token == exchange)
                .map(|(_, display)| (*display).to_owned())
                .unwrap_or_default(),
            sector,
            industry: if industry.is_empty() {
                None
            } else {
                Some(industry)
            },
            last: None,
            change_pct: None,
            volume: None,
            market_cap: cap,
        });
    }
    if members.is_empty() {
        return Err(unavailable());
    }
    Ok(members)
}

/// Parses a capitalization the way Python's `decimal.Decimal(text)` does:
/// a plain decimal or scientific notation such as `3e12`, which
/// rust_decimal's parser refuses.
fn parse_cap(text: &str) -> Result<Decimal, ()> {
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().map_err(|_| ())? as isize),
        None => (text, 0),
    };
    if exponent == 0 {
        return Decimal::from_str(mantissa).map_err(|_| ());
    }
    // Shift the decimal point right by the exponent over the digits.
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa.strip_prefix('+').unwrap_or(mantissa)),
    };
    let (integer, fraction) = match mantissa.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (mantissa, ""),
    };
    let digits = format!("{integer}{fraction}");
    let point = integer.len() as isize + exponent;
    let mut out = String::from(sign);
    if point <= 0 {
        out.push_str("0.");
        for _ in 0..-point {
            out.push('0');
        }
        out.push_str(&digits);
    } else if point as usize >= digits.len() {
        out.push_str(&digits);
        for _ in 0..(point as usize - digits.len()) {
            out.push('0');
        }
    } else {
        let split = point as usize;
        out.push_str(&digits[..split]);
        out.push('.');
        out.push_str(&digits[split..]);
    }
    Decimal::from_str(&out).map_err(|_| ())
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
fn parse_csv(text: &str) -> Result<Vec<Vec<String>>, HeatmapError> {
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
                // A fresh line starts a fresh field: without this reset
                // a quoted first field after an unquoted line would be
                // refused as a quote inside an unquoted field.
                started = false;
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
fn unavailable() -> HeatmapError {
    HeatmapError(LICENSED_UNAVAILABLE.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a licensed membership CSV with `rows` after the header.
    fn membership(rows: &[&str]) -> Vec<u8> {
        let mut text = String::from("Symbol,Name,Exchange,Sector,Industry,Market Cap USD\n");
        for row in rows {
            text.push_str(row);
            text.push('\n');
        }
        text.into_bytes()
    }

    /// Reads the licensed file with the Python order and metadata.
    #[test]
    fn reads_licensed_membership_files() {
        let good = membership(&[
            "AAPL,Apple Inc.,Nasdaq,Information Technology,Computers,3000000000000",
            "BRK.B,Berkshire Hathaway,NYSE,Financials,,",
        ]);
        let rows = parse_members(&good).unwrap();
        assert_eq!(rows.len(), 2, "file order is kept");
        assert_eq!(rows[0].symbol, "AAPL");
        assert_eq!(rows[0].exchange, "Nasdaq");
        assert_eq!(
            rows[0].market_cap,
            Some(Decimal::from_str_exact("3000000000000").unwrap()),
            "3e12"
        );
        assert_eq!(rows[1].industry, None, "blank industries read None");
        assert_eq!(rows[1].market_cap, None);
        assert!(parse_members(&membership(&[])).is_err(), "empty membership");
        assert!(parse_members(&b"x".repeat(MAX_BYTES as usize + 1)).is_err());
    }

    /// Refuses invalid members with the one unavailable error.
    #[test]
    fn refuses_invalid_members() {
        for row in [
            "aapl,Apple,Nasdaq,Technology,,",
            "AAPL,,Nasdaq,Technology,,",
            "AAPL,Apple,LSE,Technology,,",
            "AAPL,Apple,Nasdaq,,, ",
            "AAPL,Apple,Nasdaq,Technology,,0",
            "AAPL,Apple,Nasdaq,Technology,,-5",
            "AAPL,Apple,Nasdaq,Technology,,not-a-number",
            "AAPL,Apple,Nasdaq,Technology,,1e19",
        ] {
            assert!(
                parse_members(&membership(&[row])).is_err(),
                "refused: {row}"
            );
        }
        assert!(
            parse_members(&membership(&[
                "AAPL,Apple,Nasdaq,Technology,,",
                "AAPL,Apple Again,Nasdaq,Technology,,"
            ]))
            .is_err(),
            "duplicate symbols"
        );
    }

    /// Maps the three accepted exchange tokens to display names.
    #[test]
    fn maps_exchange_display_names() {
        let rows = parse_members(&membership(&[
            "A,A,NASDAQ,Technology,,",
            "B,B,nyse,Financials,,",
            "C,C,Amex,Technology,,",
        ]))
        .unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row.exchange.as_str())
                .collect::<Vec<_>>(),
            ["Nasdaq", "NYSE", "NYSE American"]
        );
    }

    /// Skips blank lines and reads scientific-notation capitalizations.
    #[test]
    fn skips_blank_lines_and_scientific_caps() {
        // A trailing blank line carries no record (the Python csv reader
        // skips it), and `3e12` reads as 3,000,000,000,000.
        let mut text = String::from("Symbol,Name,Exchange,Sector,Industry,Market Cap USD\n");
        text.push_str("AAPL,Apple,Nasdaq,Technology,,3e12\n");
        text.push('\n');
        let rows = parse_members(text.as_bytes()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].market_cap, Decimal::from_str("3000000000000").ok());
    }

    /// Parses quoted fields, doubled quotes and CRLF endings.
    #[test]
    fn parses_csv_quoting() {
        let records = parse_csv("a,\"b,c\"\"d\",e\r\ng,h\r\n").unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0][1], "b,c\"d");
        assert!(parse_csv("").unwrap().is_empty());
        let blank = parse_csv("a,b\n\nc,d\n").unwrap();
        assert_eq!(blank.len(), 2, "blank lines carry no record");
        let quoted_start = parse_csv("a,b\n\"c,d\",e\n").unwrap();
        assert_eq!(
            quoted_start[1],
            ["c,d", "e"],
            "a quoted first field opens a fresh line"
        );
    }
}
