// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! When an alert job fires: frequencies, price conditions and messages. A
//! port of the Python Market service's `scripts/alert_triggers.py`.
//!
//! The rules are TradingView's trigger options, which OpenTern also follows
//! (`crates/engine/src/alerts.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`), written anew with two of
//! its defects fixed:
//!
//! - A crossing needs the price to come from the other side of the level.
//!   A price that touches the level and leaves on the side it came from is
//!   not a crossing (OpenTern fires "crossing up" on `101, 100, 101` around
//!   100).
//! - A script's own `alert()` frequency is honoured (OpenTern drops it):
//!   [`effective_frequency`] combines the job's frequency with the one a
//!   Pine `alert(message, freq)` call supplies.
//!
//! Frequencies: `only_once` fires on the first trigger and the job becomes
//! Triggered; `once_per_bar` fires on the first trigger in each bar, on
//! live prices; `once_per_bar_close` judges closed bars only (the default,
//! and the behaviour of every job before frequencies existed);
//! `every_time` fires on every trigger on live prices, at most once a
//! second.

use rust_decimal::Decimal;
use std::collections::BTreeMap;

/// Frequencies evaluated on live prices rather than on closed bars.
pub const LIVE_FREQUENCIES: [&str; 3] = ["only_once", "once_per_bar", "every_time"];
/// Shortest time between two `every_time` fires of one job.
pub const EVERY_TIME_INTERVAL_MS: i64 = 1_000;
/// Every frequency, as the contract spells them.
pub const FREQUENCIES: [&str; 4] = [
    "only_once",
    "once_per_bar",
    "once_per_bar_close",
    "every_time",
];
/// Every price operator.
pub const OPERATORS: [&str; 5] = [
    "crossing",
    "crossing_up",
    "crossing_down",
    "greater_than",
    "less_than",
];
/// Every price source; `close` is the last price.
pub const SOURCES: [&str; 7] = ["close", "open", "high", "low", "hl2", "hlc3", "ohlc4"];
/// Placeholders a message may use, as TradingView names them.
pub const PLACEHOLDERS: [&str; 10] = [
    "ticker", "exchange", "interval", "open", "high", "low", "close", "volume", "time", "timenow",
];

/// The bar an alert evaluates: closed, or forming on live prices.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    /// Bar start, UTC epoch milliseconds.
    pub start_ms: i64,
    /// Bar end (exclusive), UTC epoch milliseconds.
    pub end_ms: i64,
    /// Opening price.
    pub open: Decimal,
    /// Highest price so far.
    pub high: Decimal,
    /// Lowest price so far.
    pub low: Decimal,
    /// Last price.
    pub close: Decimal,
    /// Base volume so far.
    pub volume: Decimal,
    /// Whether the bar has closed.
    pub is_final: bool,
}

/// Returns the Pine frequency a host spelling `value` names, if any.
fn pine_frequency(value: &str) -> Option<&'static str> {
    match value {
        "all" | "freq_all" | "alert.freq_all" => Some("every_time"),
        "once_per_bar" | "freq_once_per_bar" | "alert.freq_once_per_bar" => Some("once_per_bar"),
        "once_per_bar_close" | "freq_once_per_bar_close" | "alert.freq_once_per_bar_close" => {
            Some("once_per_bar_close")
        }
        _ => None,
    }
}

/// Narrows stored frequency `value`, defaulting unknown text to bar close.
fn frequency(value: &str) -> &'static str {
    match value {
        "only_once" => "only_once",
        "once_per_bar" => "once_per_bar",
        "every_time" => "every_time",
        _ => "once_per_bar_close",
    }
}

/// Combines `job_frequency` with a script event's own `event_frequency`.
///
/// This is the hook for Pine's `alert(message, freq)`: an event that
/// carries `alert.freq_all`, `alert.freq_once_per_bar` or
/// `alert.freq_once_per_bar_close` (also spelled without `alert.`, or
/// without both prefixes) is judged by that frequency, unless the
/// job fires only once, which always wins. Events without one use the job's
/// frequency.
pub fn effective_frequency(job_frequency: &str, event_frequency: Option<&str>) -> &'static str {
    let job = frequency(job_frequency);
    match event_frequency {
        Some(event) if job != "only_once" => pine_frequency(event).unwrap_or(job),
        _ => job,
    }
}

/// Decides whether a trigger on the bar starting at `bar_start_ms` fires
/// under `frequency` at `now_ms`, given the bar (`fired_bar_ms`) and time
/// (`last_fired_ms`) of the job's previous fire. The caller has already
/// established that the condition holds and the job is active.
pub fn should_fire(
    frequency: &str,
    bar_start_ms: i64,
    now_ms: i64,
    fired_bar_ms: Option<i64>,
    last_fired_ms: Option<i64>,
) -> bool {
    match frequency {
        "every_time" => last_fired_ms.is_none_or(|last| now_ms - last >= EVERY_TIME_INTERVAL_MS),
        "once_per_bar" | "once_per_bar_close" => fired_bar_ms != Some(bar_start_ms),
        _ => true,
    }
}

/// Returns whether expiry `expires_ms` (None: never) has passed at `now_ms`.
pub fn expired(expires_ms: Option<i64>, now_ms: i64) -> bool {
    expires_ms.is_some_and(|expires| now_ms >= expires)
}

/// Returns `bar`'s value of `source` as an exact sum and its divisor;
/// averages are compared as sums against the value times the divisor, so
/// no division rounds differently in the two services.
pub fn source_value(source: &str, bar: &Bar) -> (Decimal, u32) {
    let parts: &[Decimal] = match source {
        "open" => &[bar.open],
        "high" => &[bar.high],
        "low" => &[bar.low],
        "hl2" => &[bar.high, bar.low],
        "hlc3" => &[bar.high, bar.low, bar.close],
        "ohlc4" => &[bar.open, bar.high, bar.low, bar.close],
        _ => &[bar.close],
    };
    (parts.iter().sum(), parts.len() as u32)
}

/// Memory of one price condition between prices.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PriceWatch {
    /// -1 when the source was last strictly below the level, 1 when
    /// strictly above, 0 before either.
    pub side: i8,
}

impl PriceWatch {
    /// Feeds the source's next value `total` against `level` (the value
    /// times the source's divisor) and returns whether `operator` holds.
    pub fn observe(&mut self, operator: &str, total: Decimal, level: Decimal) -> bool {
        let previous = self.side;
        if total > level {
            self.side = 1;
        } else if total < level {
            self.side = -1;
        }
        let up = previous == -1 && self.side == 1;
        let down = previous == 1 && self.side == -1;
        match operator {
            "greater_than" => total > level,
            "less_than" => total < level,
            "crossing_up" => up,
            "crossing_down" => down,
            _ => up || down,
        }
    }
}

/// Formats `value` as a plain decimal string without trailing zeros
/// (Python `decimals.format_decimal`).
pub fn plain(value: Decimal) -> String {
    if value.is_zero() {
        return "0".into();
    }
    value.normalize().to_string()
}

/// Describes a price condition of `operator`, `value` and `source`, for
/// example `Price crossing up 100`.
pub fn price_summary(operator: &str, value: Decimal, source: &str) -> String {
    let source = match source {
        "close" => "Price",
        "open" => "Open",
        "high" => "High",
        "low" => "Low",
        "hl2" => "HL2",
        "hlc3" => "HLC3",
        "ohlc4" => "OHLC4",
        other => other,
    };
    let operator = match operator {
        "crossing_up" => "crossing up",
        "crossing_down" => "crossing down",
        "greater_than" => "greater than",
        "less_than" => "less than",
        other => other,
    };
    format!("{source} {operator} {}", plain(value))
}

/// Formats `time_ms` as TradingView's `{{time}}` does:
/// `YYYY-MM-DDTHH:MM:SSZ`.
pub fn iso_utc(time_ms: i64) -> String {
    jiff::Timestamp::from_second(time_ms.div_euclid(1_000))
        .map(|moment| moment.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}

/// Returns the placeholder values of a message for `instrument_id`
/// (`venue:type:SYMBOL`), timeframe `tf`, the evaluated `bar` (bar values
/// are absent without one) and fire time `now_ms`.
pub fn placeholders(
    instrument_id: &str,
    tf: &str,
    bar: Option<&Bar>,
    now_ms: i64,
) -> BTreeMap<&'static str, String> {
    let mut parts = instrument_id.splitn(3, ':');
    let venue = parts.next().unwrap_or_default();
    let symbol = parts.nth(1).unwrap_or_default();
    let mut values = BTreeMap::from([
        ("ticker", symbol.to_owned()),
        ("exchange", venue.to_uppercase()),
        ("interval", tf.to_owned()),
        ("timenow", iso_utc(now_ms)),
    ]);
    if let Some(bar) = bar {
        values.extend([
            ("open", plain(bar.open)),
            ("high", plain(bar.high)),
            ("low", plain(bar.low)),
            ("close", plain(bar.close)),
            ("volume", plain(bar.volume)),
            ("time", iso_utc(bar.start_ms)),
        ]);
    }
    values
}

/// Fills the `{{name}}` placeholders of `template` (spaces inside the
/// braces allowed) from `values`; unknown ones stay as written.
pub fn render_message(template: &str, values: &BTreeMap<&'static str, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = after[..close].trim();
        let valid = name
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && name
                .chars()
                .all(|char| char.is_ascii_alphanumeric() || char == '_' || char == '.');
        match values.get(name).filter(|_| valid) {
            Some(value) => {
                out.push_str(value);
                rest = &after[close + 2..];
            }
            None => {
                // Not a placeholder: keep one brace and look further.
                out.push('{');
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    /// Parses decimal `text`.
    fn d(text: &str) -> Decimal {
        Decimal::from_str(text).unwrap()
    }

    /// Builds a forming one-minute bar at `start_ms` closing at `close`.
    fn bar(close: &str, start_ms: i64) -> Bar {
        Bar {
            start_ms,
            end_ms: start_ms + 60_000,
            open: d(close),
            high: d(close),
            low: d(close),
            close: d(close),
            volume: d("1"),
            is_final: false,
        }
    }

    /// Feeds `prices` to a fresh watch of `operator` against 100.
    fn feed(operator: &str, prices: &[&str]) -> Vec<bool> {
        let mut watch = PriceWatch::default();
        prices
            .iter()
            .map(|price| watch.observe(operator, d(price), d("100")))
            .collect()
    }

    /// Checks that a crossing needs the price to come from the other side.
    #[test]
    fn crossings_need_the_other_side() {
        assert_eq!(
            feed("crossing_up", &["99", "101", "102", "99", "101"]),
            [false, true, false, false, true]
        );
        assert_eq!(
            feed("crossing_down", &["101", "99", "101"]),
            [false, true, false]
        );
        assert_eq!(feed("crossing", &["101", "99", "101"]), [false, true, true]);
        assert_eq!(feed("crossing", &["101"]), [false]);
    }

    /// Checks that touching the level and returning is not a crossing.
    #[test]
    fn touching_the_level_is_not_a_crossing() {
        assert_eq!(feed("crossing_up", &["101", "100", "101"]), [false; 3]);
        assert_eq!(
            feed("crossing_up", &["99", "100", "101"]),
            [false, false, true]
        );
        assert_eq!(feed("crossing", &["100", "100", "101"]), [false; 3]);
    }

    /// Checks that greater than and less than hold past the level.
    #[test]
    fn greater_and_less_than_are_states() {
        assert_eq!(
            feed("greater_than", &["99", "100", "101", "102"]),
            [false, false, true, true]
        );
        assert_eq!(
            feed("less_than", &["99", "100", "101"]),
            [true, false, false]
        );
    }

    /// Checks that averages compare exact sums.
    #[test]
    fn sources_compare_exact_sums() {
        let bar = Bar {
            open: d("100"),
            high: d("104"),
            low: d("97"),
            ..bar("103", 0)
        };
        assert_eq!(source_value("close", &bar), (d("103"), 1));
        assert_eq!(source_value("open", &bar), (d("100"), 1));
        assert_eq!(source_value("high", &bar), (d("104"), 1));
        assert_eq!(source_value("low", &bar), (d("97"), 1));
        assert_eq!(source_value("hl2", &bar), (d("201"), 2));
        assert_eq!(source_value("hlc3", &bar), (d("304"), 3));
        assert_eq!(source_value("ohlc4", &bar), (d("404"), 4));
        let mut watch = PriceWatch::default();
        assert!(watch.observe("greater_than", d("304"), d("101.33") * d("3")));
        assert!(!watch.observe("greater_than", d("304"), d("101.34") * d("3")));
    }

    /// Checks each frequency's rule.
    #[test]
    fn frequencies() {
        assert!(should_fire("only_once", 0, 5, None, None));
        let mut fired = None;
        let bars: Vec<bool> = [(0, 0), (1, 0), (60_000, 60_000), (60_500, 60_000)]
            .iter()
            .map(|&(now, start)| {
                let fire = should_fire("once_per_bar", start, now, fired, None);
                if fire {
                    fired = Some(start);
                }
                fire
            })
            .collect();
        assert_eq!(bars, [true, false, true, false]);
        assert!(should_fire("once_per_bar_close", 60_000, 1, Some(0), None));
        assert!(!should_fire(
            "once_per_bar_close",
            60_000,
            1,
            Some(60_000),
            None
        ));
        let mut last = None;
        let ticks: Vec<bool> = [0, 400, 999, 1_000, 1_500, 2_100]
            .iter()
            .map(|&now| {
                let fire = should_fire("every_time", 0, now, Some(0), last);
                if fire {
                    last = Some(now);
                }
                fire
            })
            .collect();
        assert_eq!(ticks, [true, false, false, true, false, true]);
    }

    /// Checks that expiry is inclusive and None never expires.
    #[test]
    fn expiry_is_inclusive() {
        assert!(!expired(None, i64::MAX));
        assert!(!expired(Some(1_000), 999));
        assert!(expired(Some(1_000), 1_000));
    }

    /// Checks the Pine frequency hook.
    #[test]
    fn script_frequency_hook() {
        let cases = [
            ("once_per_bar_close", None, "once_per_bar_close"),
            ("once_per_bar", Some("alert.freq_all"), "every_time"),
            ("every_time", Some("freq_once_per_bar"), "once_per_bar"),
            (
                "once_per_bar",
                Some("once_per_bar_close"),
                "once_per_bar_close",
            ),
            ("only_once", Some("alert.freq_all"), "only_once"),
            ("every_time", Some("unknown"), "every_time"),
            ("bogus", None, "once_per_bar_close"),
        ];
        for (job, event, expected) in cases {
            assert_eq!(effective_frequency(job, event), expected, "{job} {event:?}");
        }
    }

    /// Checks the placeholders against the Python service's test.
    #[test]
    fn placeholders_follow_tradingview() {
        let bar = Bar {
            open: d("64000"),
            high: d("64300.25"),
            low: d("63990"),
            volume: d("12.500"),
            ..bar("64210.50", 1_795_538_820_000)
        };
        let values = placeholders("binance:perp:BTCUSDT", "1m", Some(&bar), 1_795_538_833_250);
        let message = render_message(
            "{{ticker}} on {{exchange}} {{interval}}: {{close}} (O {{open}} H {{ high }} L \
             {{low}} V {{volume}}) at {{time}}, sent {{timenow}}; {{plot_0}} stays",
            &values,
        );
        assert_eq!(
            message,
            "BTCUSDT on BINANCE 1m: 64210.5 (O 64000 H 64300.25 L 63990 V 12.5) at \
             2026-11-24T16:47:00Z, sent 2026-11-24T16:47:13Z; {{plot_0}} stays"
        );
        let none = placeholders("mock:perp:BTCUSD", "1h", None, 0);
        assert_eq!(
            render_message("{{close}} {{ticker}}", &none),
            "{{close}} BTCUSD"
        );
        assert_eq!(render_message("{{ticker", &none), "{{ticker");
        assert_eq!(render_message("{{{ticker}}}", &none), "{BTCUSD}");
        let names: Vec<&str> = values.keys().copied().collect();
        let mut expected = PLACEHOLDERS.to_vec();
        expected.sort_unstable();
        assert_eq!(names, expected);
    }

    /// Checks the summaries.
    #[test]
    fn price_summary_names_source_operator_and_value() {
        assert_eq!(
            price_summary("crossing_up", d("100.50"), "close"),
            "Price crossing up 100.5"
        );
        assert_eq!(price_summary("less_than", d("7"), "hl2"), "HL2 less than 7");
        assert_eq!(plain(d("-0.000")), "0");
    }
}
