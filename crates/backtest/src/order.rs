// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Orders waiting in the broker emulator.
//!
//! Ported from OpenTern `crates/engine/src/broker.rs` (`Order`,
//! `OrderKind`, `OcaType`) at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes in the port: a
//! [`Direction`] type for the public script API, and builder methods so
//! hosts can write orders without filling every field.

use serde::{Deserialize, Serialize};

/// A trade direction (`strategy.long` / `strategy.short`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Buying: a long position.
    #[default]
    Long,
    /// Selling: a short position.
    Short,
}

impl Direction {
    /// Returns whether the direction is long.
    pub const fn is_long(self) -> bool {
        matches!(self, Self::Long)
    }

    /// Returns the direction that is long when `long` is true.
    pub const fn from_long(long: bool) -> Self {
        if long { Self::Long } else { Self::Short }
    }
}

/// What an order does when it fills.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderKind {
    /// `strategy.entry`: reverses an opposite position; honours pyramiding.
    Entry,
    /// `strategy.order`: adds to or reduces the position as it stands.
    Order,
    /// `strategy.exit`: a bracket (target, stop and trailing stop) on open
    /// entries.
    Exit,
    /// `strategy.close` / `strategy.close_all` (empty id): at market.
    Close,
}

/// What a filled order in a one-cancels-all group does to the others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcaType {
    /// `strategy.oca.none`: the others are left alone.
    #[default]
    None,
    /// `strategy.oca.cancel`: the others are cancelled.
    Cancel,
    /// `strategy.oca.reduce`: the others shrink by the filled quantity.
    Reduce,
}

/// An order waiting to fill.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Order {
    /// The order's id; with `kind` it identifies the order.
    pub id: String,
    /// What the order does when it fills.
    pub kind: OrderKind,
    /// Whether it buys (entries and orders; exits take their side from the
    /// position when they fill).
    pub long: bool,
    /// Contracts; `None` uses the strategy's default size.
    pub qty: Option<f64>,
    /// Limit price.
    pub limit: Option<f64>,
    /// Stop price.
    pub stop: Option<f64>,
    /// Exits: the entry they close ("" = every entry).
    pub from_entry: String,
    /// Exits and closes: how much of the position, in percent.
    pub qty_percent: f64,
    /// Exits: profit target in ticks from the average entry price.
    pub profit_ticks: Option<f64>,
    /// Exits: stop loss in ticks from the average entry price.
    pub loss_ticks: Option<f64>,
    /// The comment shown on the fill.
    pub comment: String,
    /// `strategy.close(..., immediately = true)`: fill on this tick.
    pub immediately: bool,
    /// Exits: ticks into profit at which the trailing stop activates.
    #[serde(default)]
    pub trail_points: Option<f64>,
    /// Exits: the price at which the trailing stop activates.
    #[serde(default)]
    pub trail_price: Option<f64>,
    /// Exits: how many ticks the trailing stop follows the best price.
    #[serde(default)]
    pub trail_offset: Option<f64>,
    /// The best price since the trailing stop activated (state).
    #[serde(default)]
    pub trail_best: Option<f64>,
    /// Exits: the comment for a target fill.
    #[serde(default)]
    pub comment_profit: String,
    /// Exits: the comment for a stop fill.
    #[serde(default)]
    pub comment_loss: String,
    /// Exits: the comment for a trailing-stop fill.
    #[serde(default)]
    pub comment_trailing: String,
    /// The one-cancels-all group ("" = none).
    #[serde(default)]
    pub oca_name: String,
    /// What a fill does to the rest of the group.
    #[serde(default)]
    pub oca_type: OcaType,
    /// A stop-limit whose stop has traded: a plain limit from here on.
    #[serde(default)]
    pub armed: bool,
}

impl Order {
    /// Returns a market order `id` of `kind` that buys when `long`, sized by
    /// the strategy's default, for every entry, with no comment.
    pub fn market(id: &str, kind: OrderKind, long: bool) -> Self {
        Self {
            id: id.to_owned(),
            kind,
            long,
            qty: None,
            limit: None,
            stop: None,
            from_entry: String::new(),
            qty_percent: 100.0,
            profit_ticks: None,
            loss_ticks: None,
            comment: String::new(),
            immediately: false,
            trail_points: None,
            trail_price: None,
            trail_offset: None,
            trail_best: None,
            comment_profit: String::new(),
            comment_loss: String::new(),
            comment_trailing: String::new(),
            oca_name: String::new(),
            oca_type: OcaType::None,
            armed: false,
        }
    }

    /// Returns the order with `qty` contracts.
    pub fn with_qty(mut self, qty: f64) -> Self {
        self.qty = Some(qty);
        self
    }

    /// Returns the order with limit price `limit`.
    pub fn with_limit(mut self, limit: f64) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Returns the order with stop price `stop`.
    pub fn with_stop(mut self, stop: f64) -> Self {
        self.stop = Some(stop);
        self
    }

    /// Returns the order in the one-cancels-all group `name` of `kind`.
    pub fn with_oca(mut self, name: &str, kind: OcaType) -> Self {
        self.oca_name = name.to_owned();
        self.oca_type = kind;
        self
    }

    /// Returns whether the order fills at market: closes, and entries and
    /// orders without a limit or stop.
    pub fn is_market(&self) -> bool {
        self.kind == OrderKind::Close
            || (self.kind != OrderKind::Exit && self.limit.is_none() && self.stop.is_none())
    }

    /// Returns whether the order carries a usable trailing stop.
    pub(crate) fn has_trail(&self) -> bool {
        self.trail_offset.is_some() && (self.trail_points.is_some() || self.trail_price.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the builder and the market test.
    #[test]
    fn builders_set_prices_and_groups() {
        let order = Order::market("L", OrderKind::Entry, true)
            .with_qty(2.0)
            .with_limit(95.0)
            .with_oca("g", OcaType::Reduce);
        assert_eq!(order.qty, Some(2.0));
        assert_eq!(order.limit, Some(95.0));
        assert_eq!(
            (order.oca_name.as_str(), order.oca_type),
            ("g", OcaType::Reduce)
        );
        assert!(!order.is_market());
        assert!(
            Order::market("L", OrderKind::Close, true)
                .with_stop(1.0)
                .is_market()
        );
        assert!(!Order::market("X", OrderKind::Exit, true).is_market());
        assert_eq!(Direction::from_long(false), Direction::Short);
        assert!(Direction::Long.is_long());
    }
}
