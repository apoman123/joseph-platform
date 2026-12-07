// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! `strategy.risk.*`: the rules and the state they have led to.
//!
//! Ported from OpenTern `crates/engine/src/broker.rs` (`Risk`) at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes in the port: the
//! rules are split from the bookkeeping ([`RiskRules`] and [`Risk`]),
//! `allow_entry_in` moved here from the properties, and a [`RiskRule`]
//! value sets one rule (what `strategy.risk.*` calls send).

use crate::order::Direction;
use serde::{Deserialize, Serialize};

/// A loss limit in money, or in percent of peak equity.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LossLimit {
    /// The limit's value.
    pub value: f64,
    /// Whether `value` is a percentage (`strategy.percent_of_equity`).
    pub percent: bool,
}

impl LossLimit {
    /// Returns whether equity `now` is at or past the limit below `peak`.
    pub(crate) fn reached(self, peak: f64, now: f64) -> bool {
        let limit = if self.percent {
            peak * self.value / 100.0
        } else {
            self.value
        };
        peak > now && peak - now >= limit
    }
}

/// The `strategy.risk.*` rules in force.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RiskRules {
    /// `allow_entry_in`: entries only this way; an entry the other way
    /// closes the position instead.
    pub allow_entry_in: Option<Direction>,
    /// `max_drawdown`: from peak equity; stops all trading.
    pub max_drawdown: Option<LossLimit>,
    /// `max_intraday_loss`: from the day's peak equity; stops the day.
    pub max_intraday_loss: Option<LossLimit>,
    /// `max_cons_loss_days`: losing days in a row; stops all trading.
    pub max_cons_loss_days: Option<u32>,
    /// `max_intraday_filled_orders`: fills in a day; stops the day.
    pub max_intraday_filled_orders: Option<u32>,
    /// `max_position_size`: the most contracts an entry may bring the
    /// position to.
    pub max_position_size: Option<f64>,
}

impl RiskRules {
    /// Returns whether any rule needs equity watched along the path.
    pub(crate) fn watching(&self) -> bool {
        self.max_drawdown.is_some()
            || self.max_intraday_loss.is_some()
            || self.max_cons_loss_days.is_some()
            || self.max_intraday_filled_orders.is_some()
    }
}

/// One `strategy.risk.*` call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskRule {
    /// `strategy.risk.allow_entry_in`; `None` allows both directions.
    AllowEntryIn {
        /// The direction allowed.
        direction: Option<Direction>,
    },
    /// `strategy.risk.max_drawdown`.
    MaxDrawdown {
        /// The limit.
        limit: LossLimit,
    },
    /// `strategy.risk.max_intraday_loss`.
    MaxIntradayLoss {
        /// The limit.
        limit: LossLimit,
    },
    /// `strategy.risk.max_cons_loss_days`.
    MaxConsLossDays {
        /// Losing days in a row.
        count: u32,
    },
    /// `strategy.risk.max_intraday_filled_orders`.
    MaxIntradayFilledOrders {
        /// Fills in one day.
        count: u32,
    },
    /// `strategy.risk.max_position_size`.
    MaxPositionSize {
        /// Contracts.
        contracts: f64,
    },
}

/// The rule that stopped trading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskHalt {
    /// `strategy.risk.max_drawdown`: stopped for good.
    MaxDrawdown,
    /// `strategy.risk.max_cons_loss_days`: stopped for good.
    MaxConsLossDays,
    /// `strategy.risk.max_intraday_loss`: stopped until the next session.
    MaxIntradayLoss,
    /// `strategy.risk.max_intraday_filled_orders`: stopped until the next
    /// session.
    MaxIntradayFilledOrders,
}

impl RiskHalt {
    /// Returns whether the rule stops trading for good rather than for the
    /// rest of the session.
    pub const fn is_for_good(self) -> bool {
        matches!(self, Self::MaxDrawdown | Self::MaxConsLossDays)
    }
}

/// The rules and what they have led to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Risk {
    /// The rules in force.
    pub rules: RiskRules,
    /// Trading has stopped for good.
    pub stopped: bool,
    /// Trading has stopped until the next session.
    pub stopped_today: bool,
    /// The fill count when the session opened.
    pub(crate) fills_at_open: usize,
    /// Equity when the session opened.
    pub(crate) equity_at_open: Option<f64>,
    /// The session's highest equity.
    pub(crate) peak_today: f64,
    /// Losing sessions in a row.
    pub(crate) loss_days: u32,
    /// Each time a rule stopped trading, the rule, oldest first (what a
    /// host raises the rule's `alert_message` for).
    pub halts: Vec<RiskHalt>,
}

impl Risk {
    /// Sets the rule `rule` describes.
    pub fn set(&mut self, rule: &RiskRule) {
        let rules = &mut self.rules;
        match *rule {
            RiskRule::AllowEntryIn { direction } => rules.allow_entry_in = direction,
            RiskRule::MaxDrawdown { limit } => rules.max_drawdown = Some(limit),
            RiskRule::MaxIntradayLoss { limit } => rules.max_intraday_loss = Some(limit),
            RiskRule::MaxConsLossDays { count } => rules.max_cons_loss_days = Some(count),
            RiskRule::MaxIntradayFilledOrders { count } => {
                rules.max_intraday_filled_orders = Some(count);
            }
            RiskRule::MaxPositionSize { contracts } => rules.max_position_size = Some(contracts),
        }
    }

    /// Returns the number of losing sessions in a row so far.
    pub fn loss_days(&self) -> u32 {
        self.loss_days
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks money and percent limits against a peak.
    #[test]
    fn loss_limits_in_money_and_percent() {
        let money = LossLimit {
            value: 100.0,
            percent: false,
        };
        assert!(!money.reached(1000.0, 901.0));
        assert!(money.reached(1000.0, 900.0));
        let percent = LossLimit {
            value: 5.0,
            percent: true,
        };
        assert!(!percent.reached(1000.0, 951.0));
        assert!(percent.reached(1000.0, 950.0));
        assert!(!percent.reached(1000.0, 1000.0));
    }

    /// Checks that each rule sets its own field.
    #[test]
    fn rules_set_their_fields() {
        let mut risk = Risk::default();
        assert!(!risk.rules.watching());
        risk.set(&RiskRule::MaxConsLossDays { count: 3 });
        risk.set(&RiskRule::MaxPositionSize { contracts: 5.0 });
        risk.set(&RiskRule::AllowEntryIn {
            direction: Some(Direction::Short),
        });
        assert!(risk.rules.watching());
        assert_eq!(risk.rules.max_cons_loss_days, Some(3));
        assert_eq!(risk.rules.max_position_size, Some(5.0));
        assert_eq!(risk.rules.allow_entry_in, Some(Direction::Short));
        let json = serde_json::to_value(RiskRule::MaxIntradayFilledOrders { count: 2 }).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"max_intraday_filled_orders": {"count": 2}})
        );
    }
}
