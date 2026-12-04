// SPDX-License-Identifier: AGPL-3.0-only
//! Chart intervals: the contract timeframe tokens Market accepts, their
//! nominal durations and the interval prompt's shorthand.

/// One chart interval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeframe {
    /// Contract token sent to Market, such as `5m` or `1M`.
    pub token: &'static str,
    /// Short label shown in the top bar.
    pub label: &'static str,
    /// Nominal bar duration in milliseconds (a month counts 30 days).
    pub ms: i64,
}

/// Milliseconds in one minute.
const MINUTE: i64 = 60_000;
/// Milliseconds in one hour.
const HOUR: i64 = 60 * MINUTE;
/// Milliseconds in one day.
const DAY: i64 = 24 * HOUR;

/// Every interval Market serves, shortest first.
pub const ALL: [Timeframe; 14] = [
    Timeframe {
        token: "1m",
        label: "1m",
        ms: MINUTE,
    },
    Timeframe {
        token: "3m",
        label: "3m",
        ms: 3 * MINUTE,
    },
    Timeframe {
        token: "5m",
        label: "5m",
        ms: 5 * MINUTE,
    },
    Timeframe {
        token: "15m",
        label: "15m",
        ms: 15 * MINUTE,
    },
    Timeframe {
        token: "30m",
        label: "30m",
        ms: 30 * MINUTE,
    },
    Timeframe {
        token: "1h",
        label: "1H",
        ms: HOUR,
    },
    Timeframe {
        token: "2h",
        label: "2H",
        ms: 2 * HOUR,
    },
    Timeframe {
        token: "4h",
        label: "4H",
        ms: 4 * HOUR,
    },
    Timeframe {
        token: "6h",
        label: "6H",
        ms: 6 * HOUR,
    },
    Timeframe {
        token: "8h",
        label: "8H",
        ms: 8 * HOUR,
    },
    Timeframe {
        token: "12h",
        label: "12H",
        ms: 12 * HOUR,
    },
    Timeframe {
        token: "1d",
        label: "D",
        ms: DAY,
    },
    Timeframe {
        token: "1w",
        label: "W",
        ms: 7 * DAY,
    },
    Timeframe {
        token: "1M",
        label: "M",
        ms: 30 * DAY,
    },
];

/// Tokens of the intervals shown as buttons in the top bar.
pub const QUICK: [&str; 6] = ["1m", "5m", "15m", "1h", "4h", "1d"];

/// Returns the interval whose contract token is `token`.
pub fn by_token(token: &str) -> Option<Timeframe> {
    ALL.into_iter().find(|tf| tf.token == token)
}

/// Returns the interval the prompt text `text` names: a number of minutes
/// (`5`, `60`), or a number with a unit (`4h`, `1d`, `W`, `1M`); a bare
/// unit means one. `None` when no served interval matches.
pub fn from_prompt(text: &str) -> Option<Timeframe> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, unit) = text.split_at(split);
    let count: i64 = if digits.is_empty() {
        1
    } else {
        digits.parse().ok()?
    };
    let unit_ms = match unit {
        "" | "m" => MINUTE,
        "h" | "H" => HOUR,
        "d" | "D" => DAY,
        "w" | "W" => 7 * DAY,
        "M" => 30 * DAY,
        _ => return None,
    };
    let ms = count.checked_mul(unit_ms)?;
    ALL.into_iter().find(|tf| tf.ms == ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prompt shorthand resolves minutes, units and bare units.
    #[test]
    fn prompt_shorthand() {
        assert_eq!(from_prompt("5").map(|tf| tf.token), Some("5m"));
        assert_eq!(from_prompt("60").map(|tf| tf.token), Some("1h"));
        assert_eq!(from_prompt("240").map(|tf| tf.token), Some("4h"));
        assert_eq!(from_prompt("4h").map(|tf| tf.token), Some("4h"));
        assert_eq!(from_prompt("D").map(|tf| tf.token), Some("1d"));
        assert_eq!(from_prompt("1M").map(|tf| tf.token), Some("1M"));
        assert_eq!(from_prompt("7"), None);
        assert_eq!(from_prompt("x"), None);
        assert_eq!(from_prompt("99999999999999999999"), None);
    }

    /// Every quick interval is a served interval.
    #[test]
    fn quick_intervals_exist() {
        assert!(QUICK.iter().all(|token| by_token(token).is_some()));
    }
}
