// SPDX-License-Identifier: AGPL-3.0-only
//! Risk limits: user values clamped by platform hard caps.
//!
//! Money limits (notional and daily loss) are sized in USD and scaled into
//! the account currency by [`money_factor`]. Other limits carry their unit in
//! their name (`_pct` percent, `_ms` milliseconds) or are counts.

use std::collections::BTreeMap;

use rust_decimal::Decimal;

use crate::decimals::{self, fmt};
use crate::domain::risk::DEFAULT_TWD_LIMIT_FACTOR;
use crate::error::{ErrorCode, ExecutionError};

/// Policy id recorded on every decision (2026.11.1 added LIVE arming).
pub const POLICY_VERSION: &str = "risk-policy-2026.11.1";

/// Per-account limits enforced for manual and automated orders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskLimits {
    /// Cap on gross notional of positions plus the order.
    pub max_account_notional: Decimal,
    /// Cap on the position's notional plus the order.
    pub max_position_notional: Decimal,
    /// Concurrent non-flat positions.
    pub max_open_positions: i64,
    /// Realized loss since 00:00 UTC at which new exposure pauses.
    pub max_daily_loss: Decimal,
    /// Leverage cap.
    pub max_leverage: Decimal,
    /// Maximum bid/ask spread in percent of the mid.
    pub max_spread_pct: Decimal,
    /// Maximum estimated market-order slippage in percent.
    pub max_slippage_pct: Decimal,
    /// Maximum distance of a limit/trigger price from the reference, in %.
    pub max_price_deviation_pct: Decimal,
    /// Quote freshness budget.
    pub max_quote_age_ms: i64,
    /// Order book freshness budget.
    pub max_book_age_ms: i64,
    /// Strategy signal age budget.
    pub max_signal_age_ms: i64,
    /// Venue rejects inside the window at which trading pauses.
    pub reject_spike_threshold: i64,
    /// Window of the reject spike detector.
    pub reject_window_ms: i64,
}

impl Default for RiskLimits {
    /// Returns the USD-sized defaults of an account without stored limits.
    fn default() -> Self {
        Self {
            max_account_notional: Decimal::from(1_000_000),
            max_position_notional: Decimal::from(250_000),
            max_open_positions: 10,
            max_daily_loss: Decimal::from(5_000),
            max_leverage: Decimal::from(20),
            max_spread_pct: Decimal::new(5, 1),
            max_slippage_pct: Decimal::new(5, 1),
            max_price_deviation_pct: Decimal::from(10),
            max_quote_age_ms: 15_000,
            max_book_age_ms: 15_000,
            max_signal_age_ms: 120_000,
            reject_spike_threshold: 5,
            reject_window_ms: 60_000,
        }
    }
}

/// Names of the decimal limits, in declaration order.
const DECIMAL_FIELDS: &[&str] = &[
    "max_account_notional",
    "max_position_notional",
    "max_daily_loss",
    "max_leverage",
    "max_spread_pct",
    "max_slippage_pct",
    "max_price_deviation_pct",
];

/// Names of the integer limits, in declaration order.
const INT_FIELDS: &[&str] = &[
    "max_open_positions",
    "max_quote_age_ms",
    "max_book_age_ms",
    "max_signal_age_ms",
    "reject_spike_threshold",
    "reject_window_ms",
];

impl RiskLimits {
    /// Returns the platform hard caps (USD-sized).
    pub fn platform_hard() -> Self {
        Self {
            max_account_notional: Decimal::from(5_000_000),
            max_position_notional: Decimal::from(1_000_000),
            max_open_positions: 50,
            max_daily_loss: Decimal::from(100_000),
            max_leverage: Decimal::from(50),
            max_spread_pct: Decimal::from(2),
            max_slippage_pct: Decimal::from(2),
            max_price_deviation_pct: Decimal::from(25),
            max_quote_age_ms: 60_000,
            max_book_age_ms: 60_000,
            max_signal_age_ms: 600_000,
            reject_spike_threshold: 50,
            reject_window_ms: 3_600_000,
        }
    }

    /// Returns a mutable reference to the decimal limit `name`.
    fn decimal_mut(&mut self, name: &str) -> Option<&mut Decimal> {
        Some(match name {
            "max_account_notional" => &mut self.max_account_notional,
            "max_position_notional" => &mut self.max_position_notional,
            "max_daily_loss" => &mut self.max_daily_loss,
            "max_leverage" => &mut self.max_leverage,
            "max_spread_pct" => &mut self.max_spread_pct,
            "max_slippage_pct" => &mut self.max_slippage_pct,
            "max_price_deviation_pct" => &mut self.max_price_deviation_pct,
            _ => return None,
        })
    }

    /// Returns a mutable reference to the integer limit `name`.
    fn int_mut(&mut self, name: &str) -> Option<&mut i64> {
        Some(match name {
            "max_open_positions" => &mut self.max_open_positions,
            "max_quote_age_ms" => &mut self.max_quote_age_ms,
            "max_book_age_ms" => &mut self.max_book_age_ms,
            "max_signal_age_ms" => &mut self.max_signal_age_ms,
            "reject_spike_threshold" => &mut self.reject_spike_threshold,
            "reject_window_ms" => &mut self.reject_window_ms,
            _ => return None,
        })
    }

    /// Serializes the limits as strings keyed by field name.
    pub fn to_map(&self) -> BTreeMap<String, String> {
        let mut copy = self.clone();
        let mut map = BTreeMap::new();
        for name in DECIMAL_FIELDS {
            if let Some(value) = copy.decimal_mut(name) {
                map.insert((*name).to_owned(), fmt(*value));
            }
        }
        for name in INT_FIELDS {
            if let Some(value) = copy.int_mut(name) {
                map.insert((*name).to_owned(), value.to_string());
            }
        }
        map
    }
}

/// Returns the multiplier of USD-sized money limits for `currency`:
/// `twd_limit_factor` for TWD, else 1.
pub fn money_factor(currency: &str, twd_limit_factor: Decimal) -> Decimal {
    if currency == "TWD" {
        twd_limit_factor
    } else {
        Decimal::ONE
    }
}

/// Expresses the USD-sized money limits of `base` in `currency`.
pub fn in_currency(base: &RiskLimits, currency: &str, twd_limit_factor: Decimal) -> RiskLimits {
    let factor = money_factor(currency, twd_limit_factor);
    let mut scaled = base.clone();
    if factor != Decimal::ONE {
        scaled.max_account_notional *= factor;
        scaled.max_position_notional *= factor;
        scaled.max_daily_loss *= factor;
    }
    scaled
}

/// Returns the platform hard caps in `currency`.
pub fn hard_limits(currency: &str, twd_limit_factor: Decimal) -> RiskLimits {
    in_currency(&RiskLimits::platform_hard(), currency, twd_limit_factor)
}

/// Builds effective limits from stored `values` (strings), clamped to the
/// hard caps in `currency`; keys not given keep their scaled defaults.
///
/// # Errors
///
/// `VALIDATION_FAILED` for unknown keys, unparsable or negative values.
pub fn from_mapping(
    values: Option<&BTreeMap<String, String>>,
    currency: &str,
    twd_limit_factor: Decimal,
) -> Result<RiskLimits, ExecutionError> {
    let mut limits = in_currency(&RiskLimits::default(), currency, twd_limit_factor);
    let mut caps = hard_limits(currency, twd_limit_factor);
    let Some(values) = values.filter(|v| !v.is_empty()) else {
        return Ok(limits);
    };
    for (key, raw) in values {
        let invalid = || {
            ExecutionError::new(
                ErrorCode::ValidationFailed,
                format!("invalid value for {key}: '{raw}'"),
            )
        };
        if let Some(cap) = caps.int_mut(key).map(|c| *c) {
            let parsed: i64 = raw.trim().parse().map_err(|_| invalid())?;
            if parsed < 0 {
                return Err(invalid());
            }
            if let Some(slot) = limits.int_mut(key) {
                *slot = parsed.min(cap);
            }
        } else if let Some(cap) = caps.decimal_mut(key).map(|c| *c) {
            let parsed = decimals::parse(raw).map_err(|_| invalid())?;
            if parsed < Decimal::ZERO {
                return Err(invalid());
            }
            if let Some(slot) = limits.decimal_mut(key) {
                *slot = parsed.min(cap);
            }
        } else {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                format!("unknown risk limit '{key}'"),
            ));
        }
    }
    Ok(limits)
}

/// Returns [`from_mapping`] with the default TWD factor.
///
/// # Errors
///
/// As [`from_mapping`].
pub fn from_mapping_default(
    values: Option<&BTreeMap<String, String>>,
    currency: &str,
) -> Result<RiskLimits, ExecutionError> {
    from_mapping(values, currency, DEFAULT_TWD_LIMIT_FACTOR)
}
