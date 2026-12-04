// SPDX-License-Identifier: AGPL-3.0-only
//! Exchange-calendar return calculations used by market overview boards.

use jiff::{Span, civil::Date};
use rust_decimal::Decimal;

/// One completed daily price observation in the selected source's price basis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DailyClose {
    /// Calendar date in the exchange or instrument's session timezone.
    pub session: Date,
    /// Recorded close in the instrument's quote currency.
    pub close: Decimal,
}

/// Market overview return windows, in percent units.
///
/// Each field is absent when the selected feed has insufficient evidence or
/// the denominator is invalid. Extended-session quotes are measured separately.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Returns {
    /// Return versus the caller's previous regular close or current UTC open.
    pub day: Option<Decimal>,
    /// Return versus the latest known close at or before one week ago.
    pub week: Option<Decimal>,
    /// Return versus the latest known close at or before one calendar month ago.
    pub month: Option<Decimal>,
    /// Return versus the latest known close at or before three calendar months ago.
    pub quarter: Option<Decimal>,
    /// Return versus the latest known close at or before six calendar months ago.
    pub half_year: Option<Decimal>,
    /// Return versus the last known close of the previous calendar year.
    pub year_to_date: Option<Decimal>,
    /// Return versus the latest known close at or before one calendar year ago.
    pub year: Option<Decimal>,
}

impl Returns {
    /// Computes overview returns from the selected `price` and its `session`.
    ///
    /// `day_baseline` is optional. For US stocks it is the prior regular
    /// closing value, and for crypto it is the current UTC day's open.
    /// `history` contains completed closes in ascending, unique date order
    /// with the same symbol, provider, currency and price basis as `price`.
    /// Returns each change as a percentage. Unavailable bases remain absent.
    pub fn calculate(
        price: Decimal,
        session: Date,
        day_baseline: Option<Decimal>,
        history: &[DailyClose],
    ) -> Self {
        let lookback = |span| {
            let cutoff = session.checked_sub(span).ok()?;
            change_at(history, cutoff, price)
        };
        let prior_year = Date::new(session.year().checked_sub(1).unwrap_or(i16::MIN), 12, 31)
            .ok()
            .and_then(|last_day| change_at(history, last_day, price));
        Self {
            day: day_baseline.and_then(|base| percent_change(price, base)),
            week: lookback(Span::new().days(7)),
            month: lookback(Span::new().months(1)),
            quarter: lookback(Span::new().months(3)),
            half_year: lookback(Span::new().months(6)),
            year_to_date: prior_year,
            year: lookback(Span::new().years(1)),
        }
    }
}

/// Finds the most recent close on or before `cutoff` in ascending `history`
/// and returns the change to `price` in percent units.
fn change_at(history: &[DailyClose], cutoff: Date, price: Decimal) -> Option<Decimal> {
    let latest = history
        .partition_point(|bar| bar.session <= cutoff)
        .checked_sub(1)?;
    percent_change(price, history[latest].close)
}

/// Calculates the percentage difference from `base` to `price`.
/// Missing, nonpositive or unrepresentable ratios return None.
fn percent_change(price: Decimal, base: Decimal) -> Option<Decimal> {
    if base <= Decimal::ZERO || price <= Decimal::ZERO {
        return None;
    }
    price
        .checked_sub(base)?
        .checked_div(base)?
        .checked_mul(Decimal::from(100))
        .map(|value| value.round_dp(8).normalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a closing observation from a calendar date and quote price.
    fn close(day: &str, quote: u32) -> DailyClose {
        DailyClose {
            session: day.parse().unwrap(),
            close: quote.into(),
        }
    }

    /// Uses a leap-month reference, the prior year close, and an earlier
    /// session when the cutoff falls on a closed market day.
    #[test]
    fn uses_the_latest_available_close_at_or_before_each_cutoff() {
        let history = [
            close("2023-03-30", 50),
            close("2023-12-29", 80),
            close("2024-02-29", 100),
            close("2024-03-22", 120),
            close("2024-03-25", 130),
        ];
        let result = Returns::calculate(
            150.into(),
            "2024-03-31".parse().unwrap(),
            Some(125.into()),
            &history,
        );
        assert_eq!(result.day, Some(20.into()));
        assert_eq!(result.week, Some(25.into()));
        assert_eq!(result.month, Some(50.into()));
        assert_eq!(result.year_to_date, Some(Decimal::new(875, 1)));
        assert_eq!(result.year, Some(200.into()));
    }

    /// Preserves missing history and distinguishes the day baseline from past closes.
    #[test]
    fn leaves_missing_and_zero_baselines_unavailable() {
        let history = [close("2024-06-03", 3)];
        let result = Returns::calculate(
            4.into(),
            "2024-06-04".parse().unwrap(),
            Some(Decimal::ZERO),
            &history,
        );
        assert_eq!(result, Returns::default());
        let result = Returns::calculate(
            4.into(),
            "2024-06-04".parse().unwrap(),
            Some(3.into()),
            &history,
        );
        assert_eq!(result.day, Some(Decimal::new(3_333_333_333, 8)));
    }
}
