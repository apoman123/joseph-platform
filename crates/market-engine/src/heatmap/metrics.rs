// SPDX-License-Identifier: MIT
//! Pure heatmap metric rules: changes, performance, volume and fund
//! classes, ported from the Python `market_data/domain/heatmap_metrics.py`.
//!
//! Every function returns `None` (or omits a key) when its inputs do not
//! determine the value; nothing is estimated from unrelated fields.

use jiff::{Span, Timestamp, civil::Date};
use rust_decimal::{Decimal, RoundingStrategy};
use std::{collections::BTreeMap, sync::LazyLock};

/// Sessions averaged by relative volume (today against the 10 before), as
/// the Python `RELATIVE_VOLUME_SESSIONS`.
pub const RELATIVE_VOLUME_SESSIONS: usize = 10;
/// Sessions summed by the 1W volume and turnover (trailing week), as the
/// Python `WEEK_SESSIONS`.
pub const WEEK_SESSIONS: usize = 5;
/// Sessions summed by the 1M volume and turnover (trailing month), as the
/// Python `MONTH_SESSIONS`.
pub const MONTH_SESSIONS: usize = 21;

const PERCENT_DP: u32 = 4;

/// One session's OHLCV (Python's `DailyBar`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DailyBar {
    /// Exchange-local session date.
    pub day: Date,
    /// Opening price.
    pub open: Decimal,
    /// High price.
    pub high: Decimal,
    /// Low price.
    pub low: Decimal,
    /// Closing (or latest) price.
    pub close: Decimal,
    /// Traded shares.
    pub volume: Decimal,
    /// Volume-weighted average price, None when unpublished.
    pub vwap: Option<Decimal>,
}

impl DailyBar {
    /// Traded value: volume times VWAP, else times the close (Python's
    /// `turnover`).
    pub fn turnover(&self) -> Decimal {
        self.volume * self.vwap.unwrap_or(self.close)
    }
}

/// Latest trade with the current and previous daily bars (Python's
/// `SessionQuote`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SessionQuote {
    /// Latest trade price, or None.
    pub last: Option<Decimal>,
    /// Latest trade time, UTC epoch milliseconds, or None.
    pub last_ms: Option<u64>,
    /// Current (or latest) session bar, or None.
    pub today: Option<DailyBar>,
    /// Previous session bar, or None.
    pub previous: Option<DailyBar>,
}

/// Returns the New York time zone name used for session walls.
const NEW_YORK: &str = "America/New_York";

/// Rounds `value` to `dp` places, half to even like the Python decimal
/// context.
pub fn quantize(value: Decimal, dp: u32) -> Decimal {
    value.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
}

/// Returns the percentage change from `old` to `new` (Python's `pct`):
/// `(new - old) / old * 100` rounded to 4 places, or None when a value is
/// missing or `old` is not positive.
pub fn pct(new: Option<Decimal>, old: Option<Decimal>) -> Option<Decimal> {
    let (new, old) = (new?, old?);
    if old <= Decimal::ZERO {
        return None;
    }
    Some(quantize((new - old) / old * Decimal::from(100), PERCENT_DP))
}

/// Computes the one-day colour metrics (Python's `day_metrics`):
/// `change_1d`, `gap` ((open - previous close) / previous close) and
/// `volatility_1d` ((high - low) / low), each only when its inputs are
/// present.
pub fn day_metrics(
    last: Option<Decimal>,
    previous_close: Option<Decimal>,
    open: Option<Decimal>,
    high: Option<Decimal>,
    low: Option<Decimal>,
) -> BTreeMap<String, Decimal> {
    let mut out = BTreeMap::new();
    if let Some(change) = pct(last, previous_close) {
        out.insert("change_1d".to_owned(), change);
    }
    if let Some(gap) = pct(open, previous_close) {
        out.insert("gap".to_owned(), gap);
    }
    if let (Some(high), Some(low)) = (high, low)
        && high >= low
        && let Some(volatility) = pct(Some(high), Some(low))
    {
        out.insert("volatility_1d".to_owned(), volatility);
    }
    out
}

/// Performance metrics and their calendar-day look-back, as the Python
/// `_PERIODS`.
const PERIODS: [(&str, i64); 5] = [
    ("perf_1w", 7),
    ("perf_1m", 30),
    ("perf_3m", 91),
    ("perf_6m", 182),
    ("perf_1y", 365),
];

/// Finds the last close on or before `day` (Python's
/// `_close_on_or_before`).
fn close_on_or_before(bars: &[DailyBar], day: Date) -> Option<Decimal> {
    let index = bars.partition_point(|bar| bar.day <= day).checked_sub(1)?;
    Some(bars[index].close)
}

/// Computes performance, relative volume and multi-session sizes (Python's
/// `history_metrics`): `perf_1w` ... `perf_1y` and `perf_ytd` (close on or
/// before the look-back date, which must be covered by the history),
/// `volume_1w`, `volume_1m`, `turnover_1w`, `turnover_1m` (trailing 5 and
/// 21 sessions, only with that many sessions) and `relative_volume`
/// (today's volume over the average of the 10 previous sessions).
pub fn history_metrics(
    bars: &[DailyBar],
    last: Option<Decimal>,
    today: Date,
) -> BTreeMap<String, Decimal> {
    let mut out = BTreeMap::new();
    if bars.is_empty() {
        return out;
    }
    let mut ordered: Vec<DailyBar> = bars.to_vec();
    ordered.sort_by_key(|bar| bar.day);
    let first = ordered[0].day;
    let mut references: Vec<(&str, Date)> = PERIODS
        .iter()
        .filter_map(|(name, span)| {
            today
                .checked_sub(Span::new().days(*span))
                .ok()
                .map(|day| (*name, day))
        })
        .collect();
    if let Ok(ytd) = Date::new(today.year().saturating_sub(1), 12, 31) {
        references.push(("perf_ytd", ytd));
    }
    for (name, reference) in references {
        if reference < first {
            continue;
        }
        if let Some(value) = pct(last, close_on_or_before(&ordered, reference)) {
            out.insert(name.to_owned(), value);
        }
    }
    for (suffix, count) in [("1w", WEEK_SESSIONS), ("1m", MONTH_SESSIONS)] {
        if ordered.len() >= count {
            let window = &ordered[ordered.len() - count..];
            let volume = window
                .iter()
                .fold(Decimal::ZERO, |sum, bar| sum + bar.volume);
            let turnover = window
                .iter()
                .fold(Decimal::ZERO, |sum, bar| sum + bar.turnover());
            out.insert(format!("volume_{suffix}"), volume);
            out.insert(format!("turnover_{suffix}"), quantize(turnover, 0));
        }
    }
    let current = ordered[ordered.len() - 1];
    let before: Vec<&DailyBar> = ordered.iter().filter(|bar| bar.day < current.day).collect();
    let before = &before[before.len().saturating_sub(RELATIVE_VOLUME_SESSIONS)..];
    if current.day == today && before.len() == RELATIVE_VOLUME_SESSIONS {
        let sum: Decimal = before
            .iter()
            .fold(Decimal::ZERO, |sum, bar| sum + bar.volume);
        let average = sum / Decimal::from(RELATIVE_VOLUME_SESSIONS);
        if average > Decimal::ZERO {
            out.insert(
                "relative_volume".to_owned(),
                quantize(current.volume / average, PERCENT_DP),
            );
        }
    }
    out
}

/// Asset classes recognized in fund names, in precedence order, as the
/// Python `_FUND_CLASSES`.
const FUND_CLASSES: [(&str, &str); 5] = [
    (
        "Crypto",
        r"bitcoin|\bether(eum)?\b|crypto|solana|\bxrp\b|digital asset|比特幣|以太",
    ),
    (
        "Fixed income",
        r"bond|treasur|t-bill|\bbill\b|muni|aggregate|corporate|credit|high yield|fixed income|mortgage|\btips\b|floating rate|債|公債|投等",
    ),
    (
        "Commodity",
        r"gold|silver|\boil\b|crude|commodit|metals|copper|natural gas|platinum|palladium|agricultur|黃金|白銀|原油|商品|期銅",
    ),
    (
        "Currency",
        r"currency|\bdollar\b|\byen\b|\beuro\b|\byuan\b|\bfx\b|匯|貨幣",
    ),
    (
        "Multi-asset/Alternative",
        r"allocation|multi-asset|balanced|hedge|alternative|volatility|\bvix\b|managed futures|target date|多重資產|平衡",
    ),
];

/// Classifies a fund by keywords of its name (Python's `classify_fund`):
/// `Crypto`, `Fixed income`, `Commodity`, `Currency`,
/// `Multi-asset/Alternative` or, without a keyword, `Equity`. The patterns
/// match case-insensitively like the Python `re.I` flags.
pub fn classify_fund(name: Option<&str>) -> &'static str {
    let text = name.unwrap_or_default();
    let text = text.to_lowercase();
    for (label, _) in FUND_CLASSES {
        if fund_pattern(label).is_match(&text) {
            return label;
        }
    }
    "Equity"
}

/// Returns the compiled case-insensitive pattern of one fund class.
fn fund_pattern(label: &str) -> regex::Regex {
    static PATTERNS: LazyLock<BTreeMap<&'static str, regex::Regex>> = LazyLock::new(|| {
        FUND_CLASSES
            .iter()
            .map(|(name, pattern)| {
                (
                    *name,
                    regex::RegexBuilder::new(pattern)
                        .case_insensitive(true)
                        .build()
                        .expect("valid fund pattern"),
                )
            })
            .collect()
    });
    PATTERNS
        .get(label)
        .cloned()
        .unwrap_or_else(|| regex::Regex::new("$^").expect("empty pattern"))
}

/// Formats a metric value as a contract decimal string (Python's
/// `to_text`): plain decimal without exponent or trailing zeros.
pub fn to_text(value: Decimal) -> String {
    if value.is_zero() {
        return "0".to_owned();
    }
    let text = value.normalize().to_string();
    let text = match text.find('.') {
        Some(dot) => {
            let fraction = text[dot + 1..].trim_end_matches('0');
            if fraction.is_empty() {
                text[..dot].to_owned()
            } else {
                format!("{}.{}", &text[..dot], fraction)
            }
        }
        None => text,
    };
    if text.is_empty() || text == "-0" {
        "0".to_owned()
    } else {
        text
    }
}

/// Computes the one-day and extended-hours metrics of a US quote (Python's
/// `session_metrics`).
///
/// The one-day metrics compare the current regular-session bar with the
/// previous one, so they stay regular-session values before the open and
/// after the close. The pre-market change compares a latest trade before
/// the open with the previous close; the post-market change compares a
/// latest trade after the close with that session's close.
pub fn session_metrics(quote: &SessionQuote) -> BTreeMap<String, Decimal> {
    let mut out = BTreeMap::new();
    if let Some(today) = quote.today {
        let previous_close = quote.previous.map(|previous| previous.close);
        out.extend(day_metrics(
            Some(today.close),
            previous_close,
            Some(today.open),
            Some(today.high),
            Some(today.low),
        ));
        out.insert("volume_1d".to_owned(), today.volume);
        out.insert("turnover_1d".to_owned(), quantize(today.turnover(), 0));
    }
    let (Some(last), Some(last_ms)) = (quote.last, quote.last_ms) else {
        return out;
    };
    let Ok(moment) = Timestamp::from_millisecond(last_ms.cast_signed()) else {
        return out;
    };
    let Ok(moment) = moment.in_tz(NEW_YORK) else {
        return out;
    };
    let date = moment.date();
    let Some(session) = joseph_market_core::calendar::XNYS.session(date) else {
        return out;
    };
    if last_ms < session.open_ms {
        // Before the open the latest daily bar is the previous session's.
        let mut reference = quote.previous;
        if let Some(today) = quote.today
            && today.day < date
        {
            reference = Some(today);
        }
        if let Some(value) = pct(Some(last), reference.map(|bar| bar.close)) {
            out.insert("premarket_change".to_owned(), value);
        }
    } else if last_ms >= session.close_ms
        && quote.today.is_some_and(|today| today.day == date)
        && let Some(today) = quote.today
        && let Some(value) = pct(Some(last), Some(today.close))
    {
        out.insert("postmarket_change".to_owned(), value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::prelude::FromStr as _;

    /// Builds a bar around `close` with volume `volume` (Python test's
    /// `_bar`).
    fn bar(
        day: &str,
        close: &str,
        volume: &str,
        open: Option<&str>,
        vwap: Option<&str>,
    ) -> DailyBar {
        let price: Decimal = close.parse().unwrap();
        DailyBar {
            day: day.parse().unwrap(),
            open: open.unwrap_or(close).parse().unwrap(),
            high: price + Decimal::ONE,
            low: price - Decimal::ONE,
            close: price,
            volume: volume.parse().unwrap(),
            vwap: vwap.map(|value| value.parse().unwrap()),
        }
    }

    /// Computes change, gap and range only from present inputs.
    #[test]
    fn computes_pct_and_day_metrics() {
        let hundred: Decimal = Decimal::from(100);
        assert_eq!(
            pct(Some(Decimal::from(110)), Some(hundred)),
            Some(Decimal::from(10))
        );
        assert_eq!(pct(Some(Decimal::ONE), Some(Decimal::ZERO)), None);
        assert_eq!(pct(None, Some(Decimal::ONE)), None);
        let values = day_metrics(
            Some(Decimal::from(102)),
            Some(hundred),
            Some(Decimal::from(101)),
            Some(Decimal::from(105)),
            Some(hundred),
        );
        assert_eq!(
            values.get("change_1d"),
            Some(&quantize(Decimal::from(2), 4))
        );
        assert_eq!(values.get("gap"), Some(&quantize(Decimal::from(1), 4)));
        assert_eq!(
            values.get("volatility_1d"),
            Some(&quantize(Decimal::from(5), 4))
        );
        assert!(day_metrics(Some(Decimal::ONE), None, None, None, None).is_empty());
    }

    /// Measures performance only when the look-back date is covered.
    #[test]
    fn history_metrics_need_covering_history() {
        let today: Date = "2026-11-20".parse().unwrap();
        let mut days: Vec<Date> = (0..=400)
            .map(|n| today.checked_sub(Span::new().days(n)).unwrap())
            .collect();
        days.reverse();
        let bars: Vec<DailyBar> = days
            .iter()
            .enumerate()
            .map(|(n, day)| DailyBar {
                day: *day,
                open: Decimal::from(100 + n),
                high: Decimal::from(101 + n),
                low: Decimal::from(99 + n),
                close: Decimal::from(100 + n),
                volume: Decimal::from(10),
                vwap: None,
            })
            .collect();
        let last = Decimal::from(500);
        let values = history_metrics(&bars, Some(last), today);
        let week_ago = today.checked_sub(Span::new().days(7)).unwrap();
        let reference = Decimal::from(100 + days.iter().position(|day| *day == week_ago).unwrap());
        assert_eq!(
            values.get("perf_1w"),
            pct(Some(last), Some(reference)).as_ref()
        );
        let ytd = Date::new(2025, 12, 31).unwrap();
        let ytd_ref = Decimal::from(100 + days.iter().position(|day| *day == ytd).unwrap());
        assert_eq!(
            values.get("perf_ytd"),
            pct(Some(last), Some(ytd_ref)).as_ref()
        );
        assert_eq!(values.get("volume_1w"), Some(&Decimal::from(50)));
        assert_eq!(values.get("volume_1m"), Some(&Decimal::from(210)));
        assert_eq!(
            values.get("relative_volume"),
            Some(&quantize(Decimal::from(1), 4))
        );
        let short = history_metrics(&bars[bars.len() - 10..], Some(last), today);
        assert!(!short.contains_key("perf_1m"));
        assert!(short.contains_key("perf_1w"));
        assert!(!short.contains_key("volume_1m"));
        assert!(!short.contains_key("relative_volume"));
        assert!(history_metrics(&[], Some(Decimal::ONE), today).is_empty());
    }

    /// Divides today's volume by the average of the previous ten.
    #[test]
    fn relative_volume_compares_today_with_ten_sessions() {
        let today: Date = "2026-11-20".parse().unwrap();
        let mut bars: Vec<DailyBar> = (0..11)
            .map(|n| {
                let day = today.checked_sub(Span::new().days(11 - n)).unwrap();
                bar(&day.to_string(), "10", "100", None, None)
            })
            .collect();
        bars[10] = bar(&today.to_string(), "10", "250", None, None);
        let values = history_metrics(&bars, Some(Decimal::from(10)), today);
        assert_eq!(
            values.get("relative_volume"),
            Some(&quantize(Decimal::new(25, 1), 4))
        );
        let stale = history_metrics(&bars[..10], Some(Decimal::from(10)), today);
        assert!(!stale.contains_key("relative_volume"));
    }

    /// Uses VWAP times volume, else the close.
    #[test]
    fn turnover_prefers_vwap() {
        let day = bar("2026-11-20", "10", "5", None, Some("11"));
        assert_eq!(day.turnover(), Decimal::from(55));
        let plain = bar("2026-11-20", "10", "5", None, None);
        assert_eq!(plain.turnover(), Decimal::from(50));
    }

    /// Returns a New York wall time in UTC milliseconds (Python test's
    /// `_ms`).
    fn ms(day: &str, hour: i64, minute: i64) -> u64 {
        let date: Date = day.parse().unwrap();
        let session = joseph_market_core::calendar::XNYS.session(date).unwrap();
        let delta = ((hour - 9) * 60 + minute - 30) * 60_000;
        (session.open_ms as i64 + delta) as u64
    }

    /// Measures pre-market against the previous close, post against
    /// today's.
    #[test]
    fn extended_hours_changes() {
        let previous = bar("2026-11-19", "100", "100", None, None);
        let today = bar("2026-11-20", "100", "100", Some("99"), None);
        for (hour, metric, expected) in [
            (8, Some("premarket_change"), Decimal::new(5, 0)),
            (17, Some("postmarket_change"), Decimal::new(-1, 0)),
            (11, None, Decimal::ZERO),
        ] {
            let last = if hour < 9 {
                Decimal::from(105)
            } else {
                Decimal::from(99)
            };
            let quote = if hour < 9 {
                SessionQuote {
                    last: Some(last),
                    last_ms: Some(ms("2026-11-20", hour, 0)),
                    today: Some(previous),
                    previous: None,
                }
            } else {
                SessionQuote {
                    last: Some(last),
                    last_ms: Some(ms("2026-11-20", hour, 0)),
                    today: Some(today),
                    previous: Some(previous),
                }
            };
            let values = session_metrics(&quote);
            let extended = ["premarket_change", "postmarket_change"]
                .iter()
                .any(|key| values.contains_key(*key));
            match metric {
                None => {
                    assert!(!extended);
                    assert_eq!(values.get("change_1d"), Some(&quantize(Decimal::ZERO, 4)));
                    assert_eq!(values.get("gap"), Some(&quantize(Decimal::new(-1, 0), 4)));
                }
                Some(metric) => {
                    assert_eq!(values.get(metric), Some(&quantize(expected, 4)));
                }
            }
        }
    }

    /// Reports nothing without bars or a trade.
    #[test]
    fn session_metrics_without_bars() {
        assert!(session_metrics(&SessionQuote::default()).is_empty());
        let saturday = ms("2026-11-20", 12, 0) + 86_400_000u64;
        let quote = SessionQuote {
            last: Some(Decimal::ONE),
            last_ms: Some(saturday),
            today: None,
            previous: None,
        };
        assert!(session_metrics(&quote).is_empty());
    }

    /// Classifies funds by name keywords.
    #[test]
    fn fund_classes() {
        for (name, label) in [
            (Some("iShares 20+ Year Treasury Bond ETF"), "Fixed income"),
            (Some("SPDR Gold Shares"), "Commodity"),
            (Some("iShares Bitcoin Trust ETF"), "Crypto"),
            (
                Some("Invesco CurrencyShares Japanese Yen Trust"),
                "Currency",
            ),
            (
                Some("iShares Core Growth Allocation ETF"),
                "Multi-asset/Alternative",
            ),
            (Some("SPDR S&P 500 ETF Trust"), "Equity"),
            (Some("元大美債20年"), "Fixed income"),
            (Some("期元大S&P黃金"), "Commodity"),
            (Some("元大台灣50"), "Equity"),
            (None, "Equity"),
        ] {
            assert_eq!(classify_fund(name), label, "{name:?}");
        }
    }

    /// Formats decimals without exponent or trailing zeros.
    #[test]
    fn formats_decimal_strings() {
        assert_eq!(to_text(Decimal::from_str("94700.500").unwrap()), "94700.5");
        assert_eq!(to_text(Decimal::from_str("100.00").unwrap()), "100");
        assert_eq!(to_text(Decimal::ZERO), "0");
        assert_eq!(to_text(Decimal::from_str("-0.000").unwrap()), "0");
        assert_eq!(to_text(Decimal::from_str("0.5000").unwrap()), "0.5");
    }
}
