// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The script-level strategy API: what Pine's `strategy.*` calls, and the
//! Rust and Python script SDKs' equivalents, do to the broker.
//!
//! Every host language sends the same [`Command`] values, so a run can be
//! recorded and replayed (see [`crate::run`]). The readers here are the
//! `strategy.*` variables that are not plain broker fields.
//!
//! Ported from OpenTern `crates/pine/src/natives/strategy.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. The order rules (a given
//! quantity that is not above zero orders nothing; `strategy.close` of an
//! entry that is not open is ignored; an exit placed again keeps its
//! trailing stop's progress; an exit without a level is ignored) moved
//! from the Pine natives into the broker so the SDKs share them. Pine
//! values became typed argument structs.

use crate::broker::Broker;
use crate::ledger::percent_of;
use crate::order::{Direction, OcaType, Order, OrderKind};
use crate::risk::RiskRule;
use serde::{Deserialize, Serialize};

/// Returns whether an optional quantity was given but orders nothing.
fn nothing(qty: Option<f64>) -> bool {
    qty.is_some_and(|q| q.is_nan() || q <= 0.0)
}

/// Returns `value` unless it is NaN (Pine's `na`).
fn given(value: Option<f64>) -> Option<f64> {
    value.filter(|v| !v.is_nan())
}

/// Returns `comment`, or `id` when the comment is empty.
fn comment_or(comment: &str, id: &str) -> String {
    if comment.is_empty() {
        id.to_owned()
    } else {
        comment.to_owned()
    }
}

/// Returns true when `when` carries the default (unset or `true`), which
/// the tape and the wire leave out.
fn when_is_default(when: &Option<bool>) -> bool {
    !matches!(when, Some(false))
}

/// Returns true when `flag` is `false`, which the tape and the wire leave
/// out.
fn is_false(flag: &bool) -> bool {
    !*flag
}

/// Arguments of `strategy.entry` and `strategy.order`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EntryArgs {
    /// The order's id.
    pub id: String,
    /// Buy or sell.
    pub direction: Direction,
    /// Contracts; `None` uses the default size.
    pub qty: Option<f64>,
    /// Limit price.
    pub limit: Option<f64>,
    /// Stop price.
    pub stop: Option<f64>,
    /// One-cancels-all group.
    pub oca_name: String,
    /// What a fill does to the rest of the group.
    pub oca_type: OcaType,
    /// The fill's comment (defaults to the id).
    pub comment: String,
    /// `alert_message`: the alert message the fills raise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alert_message: String,
    /// `disable_alert`: the fills raise no alert.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_alert: bool,
    /// `when`: `Some(false)` skips the call; the hosts check it before
    /// placing the order, as TradingView does.
    #[serde(default, skip_serializing_if = "when_is_default")]
    pub when: Option<bool>,
}

impl EntryArgs {
    /// Returns a market order `id` going `direction`.
    pub fn new(id: &str, direction: Direction) -> Self {
        Self {
            id: id.to_owned(),
            direction,
            ..Self::default()
        }
    }

    /// Returns the order with `qty` contracts.
    pub fn qty(mut self, qty: f64) -> Self {
        self.qty = Some(qty);
        self
    }

    /// Returns the order with limit price `limit`.
    pub fn limit(mut self, limit: f64) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Returns the order with stop price `stop`.
    pub fn stop(mut self, stop: f64) -> Self {
        self.stop = Some(stop);
        self
    }

    /// Returns the order in one-cancels-all group `name` of `kind`.
    pub fn oca(mut self, name: &str, kind: OcaType) -> Self {
        self.oca_name = name.to_owned();
        self.oca_type = kind;
        self
    }

    /// Returns the order with `comment`.
    pub fn comment(mut self, comment: &str) -> Self {
        self.comment = comment.to_owned();
        self
    }

    /// Returns the order whose fills raise `alert_message`.
    pub fn alert_message(mut self, message: &str) -> Self {
        self.alert_message = message.to_owned();
        self
    }

    /// Returns the order whose fills raise no alert.
    pub fn disable_alert(mut self, disable: bool) -> Self {
        self.disable_alert = disable;
        self
    }

    /// Returns the order the host places only when `when` is not `false`.
    pub fn when(mut self, when: bool) -> Self {
        self.when = Some(when);
        self
    }
}

/// Arguments of `strategy.exit`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExitArgs {
    /// The exit's id.
    pub id: String,
    /// The entry it closes ("" = every entry).
    pub from_entry: String,
    /// Contracts; wins over `qty_percent`.
    pub qty: Option<f64>,
    /// Percent of the entered size; `None` is 100.
    pub qty_percent: Option<f64>,
    /// Profit target in ticks from the average entry price.
    pub profit: Option<f64>,
    /// Target price.
    pub limit: Option<f64>,
    /// Stop loss in ticks from the average entry price.
    pub loss: Option<f64>,
    /// Stop price.
    pub stop: Option<f64>,
    /// Price that activates the trailing stop.
    pub trail_price: Option<f64>,
    /// Ticks into profit that activate the trailing stop.
    pub trail_points: Option<f64>,
    /// Ticks the trailing stop follows the best price by.
    pub trail_offset: Option<f64>,
    /// One-cancels-all group.
    pub oca_name: String,
    /// The fill's comment (defaults to the id).
    pub comment: String,
    /// The comment of a target fill.
    pub comment_profit: String,
    /// The comment of a stop fill.
    pub comment_loss: String,
    /// The comment of a trailing-stop fill.
    pub comment_trailing: String,
    /// `alert_message`: the alert message the fills raise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alert_message: String,
    /// `alert_profit`: the target leg's alert message.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alert_profit: String,
    /// `alert_loss`: the stop leg's alert message.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alert_loss: String,
    /// `alert_trailing`: the trailing leg's alert message.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alert_trailing: String,
    /// `disable_alert`: the fills raise no alert.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_alert: bool,
    /// `when`: `Some(false)` skips the call; the hosts check it before
    /// placing the exit, as TradingView does.
    #[serde(default, skip_serializing_if = "when_is_default")]
    pub when: Option<bool>,
}

impl ExitArgs {
    /// Returns an exit `id` for the entry `from_entry` with no levels yet.
    pub fn new(id: &str, from_entry: &str) -> Self {
        Self {
            id: id.to_owned(),
            from_entry: from_entry.to_owned(),
            ..Self::default()
        }
    }

    /// Returns the exit with `qty` contracts.
    pub fn qty(mut self, qty: f64) -> Self {
        self.qty = Some(qty);
        self
    }

    /// Returns the exit with `percent` of the entered size.
    pub fn qty_percent(mut self, percent: f64) -> Self {
        self.qty_percent = Some(percent);
        self
    }

    /// Returns the exit with a target `ticks` into profit.
    pub fn profit(mut self, ticks: f64) -> Self {
        self.profit = Some(ticks);
        self
    }

    /// Returns the exit with target price `limit`.
    pub fn limit(mut self, limit: f64) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Returns the exit with a stop `ticks` into loss.
    pub fn loss(mut self, ticks: f64) -> Self {
        self.loss = Some(ticks);
        self
    }

    /// Returns the exit with stop price `stop`.
    pub fn stop(mut self, stop: f64) -> Self {
        self.stop = Some(stop);
        self
    }

    /// Returns the exit with a trailing stop that activates `points` ticks
    /// into profit and follows by `offset` ticks.
    pub fn trail_points(mut self, points: f64, offset: f64) -> Self {
        self.trail_points = Some(points);
        self.trail_offset = Some(offset);
        self
    }

    /// Returns the exit with a trailing stop that activates at `price` and
    /// follows by `offset` ticks.
    pub fn trail_price(mut self, price: f64, offset: f64) -> Self {
        self.trail_price = Some(price);
        self.trail_offset = Some(offset);
        self
    }

    /// Returns the exit with `comment`.
    pub fn comment(mut self, comment: &str) -> Self {
        self.comment = comment.to_owned();
        self
    }

    /// Returns the exit whose fills raise `alert_message`.
    pub fn alert_message(mut self, message: &str) -> Self {
        self.alert_message = message.to_owned();
        self
    }

    /// Returns the exit whose target leg raises `alert_profit`.
    pub fn alert_profit(mut self, message: &str) -> Self {
        self.alert_profit = message.to_owned();
        self
    }

    /// Returns the exit whose stop leg raises `alert_loss`.
    pub fn alert_loss(mut self, message: &str) -> Self {
        self.alert_loss = message.to_owned();
        self
    }

    /// Returns the exit whose trailing leg raises `alert_trailing`.
    pub fn alert_trailing(mut self, message: &str) -> Self {
        self.alert_trailing = message.to_owned();
        self
    }

    /// Returns the exit whose fills raise no alert.
    pub fn disable_alert(mut self, disable: bool) -> Self {
        self.disable_alert = disable;
        self
    }

    /// Returns the exit the host places only when `when` is not `false`.
    pub fn when(mut self, when: bool) -> Self {
        self.when = Some(when);
        self
    }
}

/// Arguments of `strategy.close`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloseArgs {
    /// The entry to close.
    pub id: String,
    /// The fill's comment.
    pub comment: String,
    /// Contracts; wins over `qty_percent`.
    pub qty: Option<f64>,
    /// Percent of the open size; `None` is 100.
    pub qty_percent: Option<f64>,
    /// Fill on this tick instead of the next.
    pub immediately: bool,
    /// `alert_message`: the alert the fill raises.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alert_message: String,
    /// `disable_alert`: the fill raises no alert.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_alert: bool,
    /// `when`: `Some(false)` skips the call; the hosts check it before
    /// placing the close, as TradingView does.
    #[serde(default, skip_serializing_if = "when_is_default")]
    pub when: Option<bool>,
}

impl CloseArgs {
    /// Returns a close of the entry `id`.
    pub fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            ..Self::default()
        }
    }

    /// Returns the close with `comment`.
    pub fn comment(mut self, comment: &str) -> Self {
        self.comment = comment.to_owned();
        self
    }

    /// Returns the close whose fill raises `alert_message`.
    pub fn alert_message(mut self, message: &str) -> Self {
        self.alert_message = message.to_owned();
        self
    }

    /// Returns the close whose fill raises no alert.
    pub fn disable_alert(mut self, disable: bool) -> Self {
        self.disable_alert = disable;
        self
    }

    /// Returns the close the host places only when `when` is not `false`.
    pub fn when(mut self, when: bool) -> Self {
        self.when = Some(when);
        self
    }
}

/// Arguments of `strategy.close_all`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloseAllArgs {
    /// The fill's comment.
    pub comment: String,
    /// Fill on this tick instead of the next.
    pub immediately: bool,
    /// `alert_message`: the alert the fill raises.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub alert_message: String,
    /// `disable_alert`: the fill raises no alert.
    #[serde(default, skip_serializing_if = "is_false")]
    pub disable_alert: bool,
    /// `when`: `Some(false)` skips the call; the hosts check it before
    /// placing the close, as TradingView does.
    #[serde(default, skip_serializing_if = "when_is_default")]
    pub when: Option<bool>,
}

impl CloseAllArgs {
    /// Returns a close of every open entry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the close with `comment`.
    pub fn comment(mut self, comment: &str) -> Self {
        self.comment = comment.to_owned();
        self
    }

    /// Returns the close whose fill raises `alert_message`.
    pub fn alert_message(mut self, message: &str) -> Self {
        self.alert_message = message.to_owned();
        self
    }

    /// Returns the close whose fill raises no alert.
    pub fn disable_alert(mut self, disable: bool) -> Self {
        self.disable_alert = disable;
        self
    }

    /// Returns the close the host places only when `when` is not `false`.
    pub fn when(mut self, when: bool) -> Self {
        self.when = Some(when);
        self
    }
}

/// One `strategy.*` call that changes the broker.
///
/// The alert arguments make [`ExitArgs`] the largest variant; a command is
/// built, sent and applied at once, so boxing it would only ripple through
/// every host without saving anything that matters.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// `strategy.entry`.
    Entry(EntryArgs),
    /// `strategy.order`.
    Order(EntryArgs),
    /// `strategy.exit`.
    Exit(ExitArgs),
    /// `strategy.close`.
    Close(CloseArgs),
    /// `strategy.close_all`.
    CloseAll(CloseAllArgs),
    /// `strategy.cancel`.
    Cancel {
        /// The id to cancel.
        id: String,
    },
    /// `strategy.cancel_all`.
    CancelAll,
    /// `strategy.risk.*`.
    Risk(RiskRule),
}

impl Broker {
    /// Applies `command`.
    pub fn apply(&mut self, command: &Command) {
        // On warmup bars — before the simulation start — TradingView's
        // strategy tester does not simulate: the script runs so indicators
        // warm up, but order commands are dropped. Cancels and risk rules
        // are harmless config, so they still apply.
        let places_order = matches!(
            command,
            Command::Entry(_)
                | Command::Order(_)
                | Command::Exit(_)
                | Command::Close(_)
                | Command::CloseAll(_)
        );
        if places_order && self.sim_start_ms.is_some_and(|start| self.time_ms < start) {
            return;
        }
        match command {
            Command::Entry(args) => self.entry(args),
            Command::Order(args) => self.order(args),
            Command::Exit(args) => self.exit(args),
            Command::Close(args) => self.close(args),
            Command::CloseAll(args) => self.close_all(args),
            Command::Cancel { id } => self.cancel(id),
            Command::CancelAll => self.cancel_all(),
            Command::Risk(rule) => self.risk.set(rule),
        }
    }

    /// Places an entry or order of `kind` from `args`.
    fn entry_like(&mut self, args: &EntryArgs, kind: OrderKind) {
        if nothing(args.qty) {
            return;
        }
        let mut order = Order::market(&args.id, kind, args.direction.is_long());
        order.qty = given(args.qty);
        order.limit = given(args.limit);
        order.stop = given(args.stop);
        order.oca_name.clone_from(&args.oca_name);
        order.oca_type = args.oca_type;
        order.comment = comment_or(&args.comment, &args.id);
        self.submit(order);
    }

    /// `strategy.entry`: enters, reversing an opposite position.
    pub fn entry(&mut self, args: &EntryArgs) {
        self.entry_like(args, OrderKind::Entry);
    }

    /// `strategy.order`: buys or sells, netting against the position.
    pub fn order(&mut self, args: &EntryArgs) {
        self.entry_like(args, OrderKind::Order);
    }

    /// `strategy.exit`: places or replaces a bracket. An exit without a
    /// target, stop or trailing stop is ignored; placed again, it keeps its
    /// trailing stop's progress.
    pub fn exit(&mut self, args: &ExitArgs) {
        if nothing(args.qty) || nothing(args.qty_percent) {
            return;
        }
        // The side is taken from the position when it fills.
        let mut order = Order::market(&args.id, OrderKind::Exit, true);
        order.from_entry.clone_from(&args.from_entry);
        order.qty = given(args.qty);
        order.qty_percent = given(args.qty_percent).unwrap_or(100.0).clamp(0.0, 100.0);
        order.profit_ticks = given(args.profit);
        order.limit = given(args.limit);
        order.loss_ticks = given(args.loss);
        order.stop = given(args.stop);
        order.trail_price = given(args.trail_price);
        order.trail_points = given(args.trail_points);
        order.trail_offset = given(args.trail_offset);
        order.oca_name.clone_from(&args.oca_name);
        order.comment = comment_or(&args.comment, &args.id);
        order.comment_profit.clone_from(&args.comment_profit);
        order.comment_loss.clone_from(&args.comment_loss);
        order.comment_trailing.clone_from(&args.comment_trailing);
        if let Some(old) = self
            .pending
            .iter()
            .find(|p| p.id == order.id && p.kind == OrderKind::Exit)
        {
            order.trail_best = old.trail_best;
        }
        let has_level = order.profit_ticks.is_some()
            || order.limit.is_some()
            || order.loss_ticks.is_some()
            || order.stop.is_some()
            || order.has_trail();
        if has_level {
            self.submit(order);
        }
    }

    /// `strategy.close`: closes the entry `args.id` at market; ignored when
    /// no entry of that id is open.
    pub fn close(&mut self, args: &CloseArgs) {
        if nothing(args.qty)
            || nothing(args.qty_percent)
            || !self.lots.iter().any(|lot| lot.id == args.id)
        {
            return;
        }
        let mut order = Order::market(&args.id, OrderKind::Close, true);
        order.comment.clone_from(&args.comment);
        order.qty = given(args.qty);
        order.qty_percent = given(args.qty_percent).unwrap_or(100.0).clamp(0.0, 100.0);
        order.immediately = args.immediately;
        self.submit(order);
    }

    /// `strategy.close_all`: closes the whole position at market; ignored
    /// when flat.
    pub fn close_all(&mut self, args: &CloseAllArgs) {
        if self.lots.is_empty() {
            return;
        }
        let mut order = Order::market("", OrderKind::Close, true);
        order.comment.clone_from(&args.comment);
        order.immediately = args.immediately;
        self.submit(order);
    }

    /// Returns the sum of winning trades' profit (`strategy.grossprofit`).
    pub fn gross_profit(&self) -> f64 {
        self.trades.iter().map(|t| t.pnl).filter(|p| *p > 0.0).sum()
    }

    /// Returns the sum of losing trades' loss as a positive amount
    /// (`strategy.grossloss`).
    pub fn gross_loss(&self) -> f64 {
        -self
            .trades
            .iter()
            .map(|t| t.pnl)
            .filter(|p| *p < 0.0)
            .sum::<f64>()
    }

    /// Returns the number of closed trades that broke even
    /// (`strategy.eventrades`).
    pub fn even_trades(&self) -> usize {
        self.trades.iter().filter(|t| t.pnl == 0.0).count()
    }

    /// Returns `value` in percent of the initial capital.
    fn of_capital(&self, value: f64) -> f64 {
        percent_of(value, self.props.initial_capital)
    }

    /// Returns `strategy.netprofit_percent`.
    pub fn net_profit_percent(&self) -> f64 {
        self.of_capital(self.net_profit)
    }

    /// Returns `strategy.grossprofit_percent`.
    pub fn gross_profit_percent(&self) -> f64 {
        self.of_capital(self.gross_profit())
    }

    /// Returns `strategy.grossloss_percent`.
    pub fn gross_loss_percent(&self) -> f64 {
        self.of_capital(self.gross_loss())
    }

    /// Returns the open profit at `close` in percent of the open entries'
    /// cost (`strategy.openprofit_percent`).
    pub fn open_profit_percent(&self, close: f64) -> f64 {
        let cost: f64 = self.lots.iter().map(|lot| lot.entry_value).sum();
        percent_of(self.open_profit(close), cost)
    }

    /// Returns the mean of `values`, `None` when there are none.
    fn mean(values: impl Iterator<Item = f64>) -> Option<f64> {
        let (sum, count) = values.fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
        (count > 0).then(|| sum / count as f64)
    }

    /// Returns `strategy.avg_trade`.
    pub fn avg_trade(&self) -> Option<f64> {
        Self::mean(self.trades.iter().map(|t| t.pnl))
    }

    /// Returns `strategy.avg_winning_trade`.
    pub fn avg_winning_trade(&self) -> Option<f64> {
        Self::mean(self.trades.iter().map(|t| t.pnl).filter(|p| *p > 0.0))
    }

    /// Returns `strategy.avg_losing_trade`.
    pub fn avg_losing_trade(&self) -> Option<f64> {
        Self::mean(self.trades.iter().map(|t| t.pnl).filter(|p| *p < 0.0))
    }

    /// Returns `strategy.avg_trade_percent`.
    pub fn avg_trade_percent(&self) -> Option<f64> {
        Self::mean(self.trades.iter().map(crate::ledger::Trade::profit_pct))
    }

    /// Returns `strategy.avg_winning_trade_percent`.
    pub fn avg_winning_trade_percent(&self) -> Option<f64> {
        Self::mean(
            self.trades
                .iter()
                .filter(|t| t.pnl > 0.0)
                .map(|t| t.profit_pct()),
        )
    }

    /// Returns `strategy.avg_losing_trade_percent`.
    pub fn avg_losing_trade_percent(&self) -> Option<f64> {
        Self::mean(
            self.trades
                .iter()
                .filter(|t| t.pnl < 0.0)
                .map(|t| t.profit_pct()),
        )
    }

    /// Returns `strategy.max_contracts_held_all`.
    pub fn max_contracts_held_all(&self) -> f64 {
        self.position.iter().map(|p| p.abs()).fold(0.0, f64::max)
    }

    /// Returns `strategy.max_contracts_held_long`.
    pub fn max_contracts_held_long(&self) -> f64 {
        self.position.iter().copied().fold(0.0, f64::max)
    }

    /// Returns `strategy.max_contracts_held_short`.
    pub fn max_contracts_held_short(&self) -> f64 {
        -self.position.iter().copied().fold(0.0, f64::min)
    }

    /// Returns `strategy.position_entry_name`: the oldest open entry's id.
    pub fn position_entry_name(&self) -> &str {
        self.lots.first().map_or("", |lot| lot.id.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::Bar;

    /// Returns a flat bar at `price` starting at `time_ms`.
    fn flat(time_ms: i64, price: f64) -> Bar {
        Bar::new(time_ms, price, price, price, price, 1.0)
    }

    /// Checks the order rules shared by every host language.
    #[test]
    fn script_calls_follow_pine_rules() {
        let mut broker = Broker::default();
        broker.entry(&EntryArgs::new("L", Direction::Long).qty(0.0));
        broker.entry(&EntryArgs::new("N", Direction::Long).qty(f64::NAN));
        assert!(
            broker.pending.is_empty(),
            "a quantity of 0 or na orders nothing"
        );
        broker.close(&CloseArgs::new("L"));
        broker.close_all(&CloseAllArgs::default());
        assert!(broker.pending.is_empty(), "closing nothing is ignored");
        broker.exit(&ExitArgs::new("X", "L"));
        assert!(
            broker.pending.is_empty(),
            "an exit without a level is ignored"
        );
        broker.entry(&EntryArgs::new("L", Direction::Long));
        assert_eq!(
            broker.pending[0].comment, "L",
            "the comment defaults to the id"
        );
        broker.exit(&ExitArgs::new("X", "L").trail_points(5.0, 2.0));
        broker.pending[1].trail_best = Some(110.0);
        broker.exit(&ExitArgs::new("X", "L").trail_points(5.0, 2.0).stop(90.0));
        assert_eq!(broker.pending.len(), 2);
        assert_eq!(
            broker.pending[1].trail_best,
            Some(110.0),
            "the trail's progress is kept"
        );
        broker.apply(&Command::Cancel { id: "X".to_owned() });
        assert_eq!(broker.pending.len(), 1);
        broker.apply(&Command::CancelAll);
        assert!(broker.pending.is_empty());
    }

    /// Checks the trade statistics readers on two closed trades.
    #[test]
    fn statistics_readers() {
        let mut broker = Broker::new(crate::Props {
            initial_capital: 1000.0,
            ..crate::Props::default()
        });
        let prices = [100.0, 100.0, 110.0, 110.0, 105.0, 105.0];
        for (i, price) in prices.into_iter().enumerate() {
            let bar = flat(i as i64, price);
            broker.open_bar(i, &bar);
            match i {
                0 | 2 => broker.entry(&EntryArgs::new("L", Direction::Long)),
                1 | 3 => broker.close(&CloseArgs::new("L")),
                _ => {}
            }
            broker.close_bar(&bar);
        }
        assert_eq!(broker.trades.len(), 2);
        assert_eq!(broker.gross_profit(), 10.0);
        assert_eq!(broker.gross_loss(), 5.0);
        assert_eq!(broker.net_profit_percent(), 0.5);
        assert_eq!(broker.gross_profit_percent(), 1.0);
        assert_eq!(broker.gross_loss_percent(), 0.5);
        assert_eq!(broker.avg_trade(), Some(2.5));
        assert_eq!(broker.avg_winning_trade(), Some(10.0));
        assert_eq!(broker.avg_losing_trade(), Some(-5.0));
        assert_eq!(
            broker.avg_trade_percent(),
            Some((10.0 - 5.0 / 110.0 * 100.0) / 2.0)
        );
        assert_eq!(broker.even_trades(), 0);
        assert_eq!(broker.max_contracts_held_all(), 1.0);
        assert_eq!(broker.max_contracts_held_long(), 1.0);
        assert_eq!(broker.max_contracts_held_short(), 0.0);
        assert_eq!(broker.position_entry_name(), "");
    }

    /// Checks that commands serialize externally tagged by their call name,
    /// numbers included (Joseph's `serde_json` has `arbitrary_precision`,
    /// which internally tagged enums can't read back).
    #[test]
    fn commands_serialize_by_call_name() {
        let command = Command::Entry(EntryArgs::new("L", Direction::Short).qty(2.0));
        let json = serde_json::to_value(&command).unwrap();
        assert_eq!(json["entry"]["direction"], "short");
        let back: Command = serde_json::from_value(json).unwrap();
        assert_eq!(back, command);
        let cancel: Command = serde_json::from_str(r#""cancel_all""#).unwrap();
        assert_eq!(cancel, Command::CancelAll);
        let risk: Command = serde_json::from_str(
            r#"{"risk": {"max_drawdown": {"limit": {"value": 5, "percent": true}}}}"#,
        )
        .unwrap();
        assert_eq!(
            risk,
            Command::Risk(RiskRule::MaxDrawdown {
                limit: crate::LossLimit {
                    value: 5.0,
                    percent: true
                }
            })
        );
    }
}
