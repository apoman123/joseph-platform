// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The broker emulator, driven bar by bar:
//!
//! 1. [`Broker::open_bar`] fills what was ordered on the previous bar:
//!    market orders at this bar's open, then stops, limits and exits along
//!    the intrabar path TradingView assumes (open → the nearer of high and
//!    low → the other → close), or along lower-timeframe bars with the bar
//!    magnifier ([`Broker::open_bar_magnified`]).
//! 2. The strategy runs on the bar's close and places orders
//!    ([`Broker::submit`], or the script-level calls in
//!    [`crate::strategy`]); it can read the position meanwhile.
//! 3. [`Broker::close_bar`] fills market orders at the close when
//!    `process_orders_on_close` is set (or `immediately`), checks the risk
//!    rules and records equity.
//!
//! Strategies with `calc_on_order_fills` use the resumable path in
//! [`crate::fills`] instead of steps 1 and 3.
//!
//! Ported from OpenTern `crates/engine/src/broker.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes in the port:
//! - Currency: money converts from the symbol's currency to the account's
//!   through [`Broker::set_fx_rate`] (OpenTern had no conversion).
//! - The bar magnifier (OpenTern ignored it).
//! - A trailing stop given both `trail_price` and `trail_points` activates
//!   at the nearer level, as TradingView documents; OpenTern took
//!   `trail_price`.
//! - Trades and lots carry their entry value (see [`crate::ledger`]).
//! - Exit legs are an enum instead of 0, 1 and 2.

use crate::bar::Bar;
use crate::fills::BarExecution;
use crate::ledger::{Fill, Lot, Trade, sign};
use crate::order::{OcaType, Order, OrderKind};
use crate::path::{self, Path, PriceHit};
use crate::props::{CloseEntriesRule, CommissionType, Props, QtyType};
use crate::risk::{Risk, RiskHalt};
use serde::{Deserialize, Serialize};

/// Quantities this close to zero are zero.
pub(crate) const EPS: f64 = 1e-12;

/// The exit id and comment of a margin-call liquidation.
pub const MARGIN_CALL: &str = "Margin call";

/// The exit id and comment of a close forced by a risk rule.
pub const RISK_MANAGEMENT: &str = "Risk management";

/// Which part of a `strategy.exit` bracket filled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitLeg {
    /// The profit target (`limit` / `profit`).
    Target,
    /// The stop loss (`stop` / `loss`).
    Stop,
    /// The trailing stop.
    Trail,
}

/// An exit's side, quantity, the covered entries' average price, and its
/// target and stop prices.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ExitLevels {
    /// Whether the covered entries are long.
    pub(crate) long: bool,
    /// Contracts the exit closes.
    pub(crate) qty: f64,
    /// Average price of the covered entries.
    pub(crate) avg: f64,
    /// Target price.
    pub(crate) limit: Option<f64>,
    /// Stop price.
    pub(crate) stop: Option<f64>,
}

/// Returns the account-currency rate a broker starts with.
fn one() -> f64 {
    1.0
}

/// The broker emulator: orders, position, trades and equity of one run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Broker {
    /// The strategy's properties.
    pub props: Props,
    /// Open entries, oldest first.
    pub lots: Vec<Lot>,
    /// Closed trades in closing order.
    pub trades: Vec<Trade>,
    /// Every fill in order.
    pub fills: Vec<Fill>,
    /// Orders waiting to fill, in submission order.
    pub pending: Vec<Order>,
    /// Sum of closed trades' profit, in account currency.
    pub net_profit: f64,
    /// Commission paid on every fill so far.
    pub commission_paid: f64,
    /// Equity at each bar's close.
    pub equity: Vec<f64>,
    /// Highest equity within each bar (the position marked at high or low).
    pub equity_hi: Vec<f64>,
    /// Lowest equity within each bar.
    pub equity_lo: Vec<f64>,
    /// Signed position size at each bar's close.
    pub position: Vec<f64>,
    /// Largest close-to-close drawdown of equity so far
    /// (`strategy.max_drawdown`).
    #[serde(default)]
    pub max_drawdown: f64,
    /// Largest close-to-close run-up of equity so far (`strategy.max_runup`).
    #[serde(default)]
    pub max_runup: f64,
    /// `max_drawdown` as a percentage of the peak it fell from.
    #[serde(default)]
    pub max_drawdown_pct: f64,
    /// `max_runup` as a percentage of the trough it rose from.
    #[serde(default)]
    pub max_runup_pct: f64,
    /// The quantity each margin call liquidated.
    #[serde(default)]
    pub margin_calls: Vec<f64>,
    /// The `strategy.risk.*` rules and their state.
    #[serde(default)]
    pub risk: Risk,
    /// Units of account currency per unit of the symbol's currency.
    #[serde(default = "one")]
    pub(crate) fx: f64,
    /// Index of the bar being filled.
    pub(crate) bar: usize,
    /// Start time of the bar being filled.
    pub(crate) time_ms: i64,
    /// The price orders sized from cash or equity use: the close in
    /// ordinary execution, the path price during fill callbacks.
    #[serde(default)]
    pub(crate) mark: f64,
    /// The last close recorded.
    pub(crate) last_close: f64,
    /// Highest close equity so far.
    #[serde(default)]
    pub(crate) peak: Option<f64>,
    /// Lowest close equity so far.
    #[serde(default)]
    pub(crate) trough: Option<f64>,
    /// The resumable path of a bar that recalculates on fills.
    #[serde(skip)]
    pub(crate) execution: Option<BarExecution>,
    /// Simulation start (epoch ms): order commands placed on bars that
    /// start before this time are dropped, so indicators warm up without
    /// trading, as TradingView's backtest date range does. `None` simulates
    /// from the first bar.
    #[serde(default)]
    pub(crate) sim_start_ms: Option<i64>,
}

impl Default for Broker {
    /// Returns a broker with TradingView's default properties.
    fn default() -> Self {
        Self::new(Props::default())
    }
}

impl Broker {
    /// Returns a flat broker with `props`.
    pub fn new(props: Props) -> Self {
        Self {
            props,
            lots: Vec::new(),
            trades: Vec::new(),
            fills: Vec::new(),
            pending: Vec::new(),
            net_profit: 0.0,
            commission_paid: 0.0,
            equity: Vec::new(),
            equity_hi: Vec::new(),
            equity_lo: Vec::new(),
            position: Vec::new(),
            max_drawdown: 0.0,
            max_runup: 0.0,
            max_drawdown_pct: 0.0,
            max_runup_pct: 0.0,
            margin_calls: Vec::new(),
            risk: Risk::default(),
            fx: 1.0,
            bar: 0,
            time_ms: 0,
            mark: 0.0,
            last_close: 0.0,
            peak: None,
            trough: None,
            execution: None,
            sim_start_ms: None,
        }
    }

    /// Sets the units of account currency per unit of the symbol's currency
    /// for the fills and marks that follow; a rate that is not finite and
    /// positive is ignored.
    pub fn set_fx_rate(&mut self, rate: f64) {
        if rate.is_finite() && rate > 0.0 {
            self.fx = rate;
        }
    }

    /// Returns the units of account currency per unit of symbol currency.
    pub fn fx_rate(&self) -> f64 {
        self.fx
    }

    /// Sets the simulation start: order commands placed on bars that start
    /// before `ms` are dropped (indicator warmup), as TradingView's backtest
    /// date range does. Cancels and risk rules still apply.
    pub fn set_sim_start(&mut self, ms: i64) {
        self.sim_start_ms = Some(ms);
    }

    /// Returns `value` in the symbol's currency converted to the account's
    /// (`strategy.convert_to_account`).
    pub fn convert_to_account(&self, value: f64) -> f64 {
        value * self.fx
    }

    /// Returns `value` in the account's currency converted to the symbol's
    /// (`strategy.convert_to_symbol`).
    pub fn convert_to_symbol(&self, value: f64) -> f64 {
        value / self.fx
    }

    /// Returns the price at which the position would be margin-called
    /// (`strategy.margin_liquidation_price`), if there is one.
    pub fn liquidation_price(&self) -> Option<f64> {
        let pos = self.position_size();
        let ratio = self.props.margin_ratio(pos > 0.0);
        if pos == 0.0 || ratio == 0.0 {
            return None;
        }
        // Equity at p equals the margin p needs.
        let cash = self.equity_at(0.0);
        let price = cash / (self.fx * (pos.abs() * ratio - pos));
        (price.is_finite() && price > 0.0).then_some(price)
    }

    /// Returns the equity the open position ties up at `price`
    /// (`strategy.opentrades.capital_held`).
    pub fn capital_held(&self, price: f64) -> f64 {
        let pos = self.position_size();
        pos.abs() * price * self.fx * self.props.margin_ratio(pos > 0.0)
    }

    /// Starts a new trading session, before its first bar's `open_bar`:
    /// counts a losing session and resets the intraday risk rules.
    pub fn new_day(&mut self) {
        let now = self.equity_at(self.last_close);
        let now = if now.is_finite() {
            now
        } else {
            self.props.initial_capital
        };
        if let Some(was) = self.risk.equity_at_open {
            self.risk.loss_days = if now < was {
                self.risk.loss_days + 1
            } else if now == was {
                // A day without trading doesn't end a losing streak.
                self.risk.loss_days
            } else {
                0
            };
        }
        self.risk.equity_at_open = Some(now);
        self.risk.peak_today = now;
        self.risk.fills_at_open = self.fills.len();
        self.risk.stopped_today = false;
    }

    /// Closes everything and stops trading when a risk rule is broken at
    /// `price`.
    pub(crate) fn check_risk(&mut self, price: f64) {
        if !self.risk.rules.watching() || self.risk.stopped || !price.is_finite() {
            return;
        }
        let equity = self.equity_at(price);
        let capital = self.props.initial_capital;
        let peak = self.peak.unwrap_or(capital).max(capital);
        self.risk.peak_today = self.risk.peak_today.max(equity);
        let rules = &self.risk.rules;
        let broken = [
            (
                RiskHalt::MaxDrawdown,
                rules
                    .max_drawdown
                    .is_some_and(|limit| limit.reached(peak, equity)),
            ),
            (
                RiskHalt::MaxConsLossDays,
                rules
                    .max_cons_loss_days
                    .is_some_and(|n| n > 0 && self.risk.loss_days >= n),
            ),
            (
                RiskHalt::MaxIntradayLoss,
                rules
                    .max_intraday_loss
                    .is_some_and(|limit| limit.reached(self.risk.peak_today, equity)),
            ),
            (
                RiskHalt::MaxIntradayFilledOrders,
                rules.max_intraday_filled_orders.is_some_and(|n| {
                    self.fills.len().saturating_sub(self.risk.fills_at_open) >= n as usize
                }),
            ),
        ];
        let stop = broken[0].1 || broken[1].1;
        let today = broken[2].1 || broken[3].1;
        if !(stop || today && !self.risk.stopped_today) {
            return;
        }
        let tripped = broken
            .iter()
            .find(|(halt, hit)| *hit && (stop || !halt.is_for_good()))
            .map(|(halt, _)| *halt);
        if let Some(halt) = tripped {
            self.risk.halts.push(halt);
        }
        self.risk.stopped |= stop;
        self.risk.stopped_today = true;
        self.pending.clear();
        let open = self.open_qty("");
        if open > 0.0 {
            let price = self.slip(price, self.position_size() < 0.0);
            self.close_lots("", open, price, RISK_MANAGEMENT, RISK_MANAGEMENT);
        }
    }

    /// Returns whether a risk rule forbids new orders now.
    pub fn halted(&self) -> bool {
        self.risk.stopped || self.risk.stopped_today
    }

    /// Returns the signed position size: + long, − short.
    pub fn position_size(&self) -> f64 {
        self.lots.iter().map(Lot::size).sum()
    }

    /// Returns the average entry price of the position, `None` when flat.
    pub fn position_avg_price(&self) -> Option<f64> {
        let qty: f64 = self.lots.iter().map(|lot| lot.qty).sum();
        (qty != 0.0).then(|| self.lots.iter().map(|lot| lot.qty * lot.price).sum::<f64>() / qty)
    }

    /// Returns the open position's profit at `price`, before commission,
    /// in account currency.
    pub fn open_profit(&self, price: f64) -> f64 {
        self.lots
            .iter()
            .map(|lot| (price - lot.price) * lot.size())
            .sum::<f64>()
            * self.fx
    }

    /// Returns equity with the position marked at `price`.
    pub fn equity_at(&self, price: f64) -> f64 {
        self.props.initial_capital + self.net_profit + self.open_profit(price)
    }

    /// Returns the number of closed trades with a profit.
    pub fn wins(&self) -> usize {
        self.trades.iter().filter(|trade| trade.pnl > 0.0).count()
    }

    /// Returns the number of closed trades with a loss.
    pub fn losses(&self) -> usize {
        self.trades.iter().filter(|trade| trade.pnl < 0.0).count()
    }

    /// Places `order`, or replaces the waiting one with the same id and
    /// kind. An entry or order without a quantity is sized now, at this
    /// bar's close (TradingView sizes it when placed, not at the fill: 100%
    /// of equity at the close can be more than the account has at the next
    /// open). Ignored while a risk rule halts trading.
    pub fn submit(&mut self, mut order: Order) {
        if self.halted() {
            return;
        }
        if order.qty.is_none()
            && matches!(order.kind, OrderKind::Entry | OrderKind::Order)
            && self.mark > 0.0
        {
            order.qty = Some(self.default_qty(self.mark));
        }
        if let Some(old) = self
            .pending
            .iter()
            .find(|p| p.id == order.id && p.kind == order.kind)
        {
            // The same stop-limit placed again is still armed.
            order.armed |= old.armed
                && old.stop == order.stop
                && old.limit == order.limit
                && old.long == order.long;
        }
        if let Some(execution) = &mut self.execution {
            // A restated order keeps its queue position and eligibility.
            if self.pending.contains(&order) {
                return;
            }
            execution.deferred.push((order.id.clone(), order.kind));
        }
        self.pending
            .retain(|p| !(p.id == order.id && p.kind == order.kind));
        self.pending.push(order);
    }

    /// Cancels the waiting entries, orders and exits called `id`
    /// (`strategy.cancel`); closes stay.
    pub fn cancel(&mut self, id: &str) {
        self.pending
            .retain(|p| p.id != id || p.kind == OrderKind::Close);
    }

    /// Cancels every waiting entry, order and exit (`strategy.cancel_all`).
    pub fn cancel_all(&mut self) {
        self.pending.retain(|p| p.kind == OrderKind::Close);
    }

    /// Returns the commission on a fill of `qty` at `price`.
    fn commission(&self, qty: f64, price: f64) -> f64 {
        let value = self.props.commission_value;
        match self.props.commission_type {
            CommissionType::Percent => qty * price * self.fx * value / 100.0,
            CommissionType::CashPerContract => qty * value,
            CommissionType::CashPerOrder => value,
        }
    }

    /// Returns the strategy's default order size if it filled at `price`
    /// (`strategy.default_entry_qty`), rounded down to the minimum quantity
    /// when worked out from cash or equity.
    pub fn default_qty(&self, price: f64) -> f64 {
        let value = self.props.qty_value;
        let unit = price * self.fx;
        let qty = match self.props.qty_type {
            QtyType::Fixed => return value,
            _ if unit.is_nan() || unit <= 0.0 => 0.0,
            QtyType::Cash => value / unit,
            QtyType::PercentOfEquity => {
                // The position and its entry commission together make up
                // the share of equity (checked against TradingView for
                // percent commission).
                let cash = self.equity_at(price) * value / 100.0;
                let rate = self.props.commission_value;
                match self.props.commission_type {
                    CommissionType::Percent => cash / (unit * (1.0 + rate / 100.0)),
                    CommissionType::CashPerContract => cash / (unit + rate),
                    CommissionType::CashPerOrder => (cash - rate).max(0.0) / unit,
                }
            }
        };
        self.round_qty(qty)
    }

    /// Returns `qty` rounded down to the minimum quantity (a hair of float
    /// error doesn't cost a whole contract).
    fn round_qty(&self, qty: f64) -> f64 {
        let step = self.props.min_qty;
        if step > 0.0 {
            (qty / step + 1e-9).floor() * step
        } else {
            qty
        }
    }

    /// Returns equity minus the margin the open position ties up at `price`.
    fn available_funds(&self, price: f64) -> f64 {
        let used: f64 = self
            .lots
            .iter()
            .map(|lot| lot.qty * price * self.fx * self.props.margin_ratio(lot.long))
            .sum();
        self.equity_at(price) - used
    }

    /// Returns whether the account can pay the margin for `qty` more going
    /// `long` at `price` (always, with no margin set: Pine v5's default).
    fn affordable(&self, long: bool, qty: f64, price: f64) -> bool {
        let ratio = self.props.margin_ratio(long);
        if ratio == 0.0 {
            return true;
        }
        let need = qty * price * self.fx * ratio;
        let have = self.available_funds(price);
        need <= have + 1e-9 * have.abs().max(1.0)
    }

    /// Runs TradingView's margin call at `price`: when available funds go
    /// negative, it liquidates four times the quantity that covers the
    /// shortfall (so the next bars don't call again), at that price. When
    /// the covering quantity rounds below one `min_qty` step — no partial
    /// cover can be placed — TradingView liquidates the whole position.
    pub(crate) fn margin_call(&mut self, price: f64) {
        let pos = self.position_size();
        if pos == 0.0 || !price.is_finite() || price <= 0.0 {
            return;
        }
        let ratio = self.props.margin_ratio(pos > 0.0);
        if ratio == 0.0 {
            return;
        }
        let available = self.available_funds(price);
        if available >= 0.0 {
            return;
        }
        let loss = available / ratio;
        let step = self.props.min_qty;
        let cover = (loss / (price * self.fx)).abs();
        let cover = if step > 0.0 {
            (cover / step).trunc() * step
        } else {
            cover
        };
        let mut size = (cover * 4.0).min(pos.abs());
        if size <= 0.0 {
            // TradingView closes everything when the fourfold cover
            // rounds to nothing; leaving the position would only call
            // again on the next bars.
            size = pos.abs();
        }
        let closed = self.close_lots("", size, price, MARGIN_CALL, MARGIN_CALL);
        if closed > 0.0 {
            self.margin_calls.push(closed);
        }
    }

    /// Returns the fill price of `order` triggered at `price`: slippage for
    /// market and stop orders; a limit fills at its price or better.
    pub(crate) fn fill_price(&self, order: &Order, price: f64) -> f64 {
        if order.kind == OrderKind::Close {
            self.slip(price, self.position_size() < 0.0)
        } else if order.limit.is_some() {
            price
        } else {
            self.slip(price, order.long)
        }
    }

    /// Returns where a limit triggers and what it fills for on the way from
    /// `a` to `b`, for an order that buys when `buy`.
    pub(crate) fn limit_hit(&self, limit: f64, buy: bool, a: f64, b: f64) -> Option<PriceHit> {
        let tick = path::trigger(Some(self.limit_level(limit, buy)), None, buy, a, b)?;
        Some(PriceHit {
            tick,
            fill: if buy { limit.min(a) } else { limit.max(a) },
        })
    }

    /// Returns the price that must trade for a limit at `limit` to fill:
    /// `backtest_fill_limits_assumption` ticks past it.
    pub(crate) fn limit_level(&self, limit: f64, buy: bool) -> f64 {
        let past = f64::from(self.props.fill_limits_assumption) * self.props.mintick;
        // A hair's width of rounding isn't a missed fill.
        let past = (past - self.props.mintick * 1e-6).max(0.0);
        if buy { limit - past } else { limit + past }
    }

    /// Returns where an entry or order fills on the way from `a` to `b`, if
    /// it does; arms a stop-limit whose stop trades.
    fn order_hit(&self, order: &mut Order, a: f64, b: f64) -> Option<f64> {
        match (order.limit, order.stop) {
            (Some(limit), Some(stop)) if !order.armed => {
                let at = path::trigger(None, Some(stop), order.long, a, b)?;
                order.armed = true;
                self.limit_hit(limit, order.long, at, b).map(|hit| hit.fill)
            }
            (Some(limit), _) => self.limit_hit(limit, order.long, a, b).map(|hit| hit.fill),
            (None, stop) => path::trigger(None, stop, order.long, a, b),
        }
    }

    /// Returns `price` moved by the slippage against an order that buys
    /// when `buy`.
    pub(crate) fn slip(&self, price: f64, buy: bool) -> f64 {
        let slippage = f64::from(self.props.slippage) * self.props.mintick;
        if buy {
            price + slippage
        } else {
            price - slippage
        }
    }

    /// Opens or adds `qty` of `order` at `price`; returns the quantity
    /// filled. An entry the account can't pay the margin for isn't opened.
    fn open(&mut self, order: &Order, qty: f64, price: f64, reversal_close: Option<usize>) -> f64 {
        if qty <= 0.0 || !qty.is_finite() || !self.affordable(order.long, qty, price) {
            return 0.0;
        }
        let commission = self.commission(qty, price);
        self.commission_paid += commission;
        self.lots.push(Lot {
            id: order.id.clone(),
            long: order.long,
            qty,
            orig_qty: qty,
            price,
            bar: self.bar,
            time_ms: self.time_ms,
            commission,
            entry_value: qty * price * self.fx,
            comment: order.comment.clone(),
            hi: price,
            lo: price,
        });
        self.fills.push(Fill {
            bar: self.bar,
            time_ms: self.time_ms,
            price,
            qty: qty * sign(order.long),
            id: order.id.clone(),
            comment: order.comment.clone(),
            exit: false,
            reversal_close,
            kind: Some(order.kind),
            leg: None,
            commission,
        });
        qty
    }

    /// Closes up to `qty` at `price`, oldest entries first (under
    /// `close_entries_rule = "ANY"`, only the entries called `from`);
    /// returns the quantity closed.
    pub(crate) fn close_lots(
        &mut self,
        from: &str,
        qty: f64,
        price: f64,
        exit_id: &str,
        comment: &str,
    ) -> f64 {
        let any = self.props.close_entries_rule == CloseEntriesRule::Any;
        let mut left = qty;
        let mut i = 0;
        let mut sold = 0.0;
        let mut charged = 0.0;
        let mut long = true;
        while i < self.lots.len() && left > EPS {
            if any && !from.is_empty() && self.lots[i].id != from {
                i += 1;
                continue;
            }
            let lot = self.lots[i].clone();
            let q = lot.qty.min(left);
            let share = q / lot.qty;
            let entry_commission = lot.commission * share;
            let entry_value = lot.entry_value * share;
            let exit_commission = self.commission(q, price);
            self.commission_paid += exit_commission;
            charged += exit_commission;
            let dir = sign(lot.long);
            let gross = (price - lot.price) * q * dir * self.fx;
            let pnl = gross - entry_commission - exit_commission;
            // The exit price counts too (an exit at the open of a gap bar).
            let (hi, lo) = (lot.hi.max(price), lot.lo.min(price));
            let (best, worst) = if lot.long { (hi, lo) } else { (lo, hi) };
            self.trades.push(Trade {
                entry_id: lot.id.clone(),
                exit_id: exit_id.to_owned(),
                long: lot.long,
                qty: q,
                entry_price: lot.price,
                entry_bar: lot.bar,
                entry_time_ms: lot.time_ms,
                exit_price: price,
                exit_bar: self.bar,
                exit_time_ms: self.time_ms,
                pnl,
                entry_value,
                commission: entry_commission + exit_commission,
                entry_commission,
                runup: ((best - lot.price) * q * dir * self.fx).max(0.0),
                drawdown: ((worst - lot.price) * q * dir * self.fx).min(0.0),
                entry_comment: lot.comment.clone(),
                exit_comment: comment.to_owned(),
            });
            self.net_profit += pnl;
            sold += q;
            long = lot.long;
            left -= q;
            if q >= lot.qty - EPS {
                self.lots.remove(i);
            } else {
                let rest = &mut self.lots[i];
                rest.qty -= q;
                rest.commission -= entry_commission;
                rest.entry_value -= entry_value;
                i += 1;
            }
        }
        if sold > 0.0 {
            self.fills.push(Fill {
                bar: self.bar,
                time_ms: self.time_ms,
                price,
                qty: -sold * sign(long),
                id: exit_id.to_owned(),
                comment: comment.to_owned(),
                exit: true,
                reversal_close: None,
                kind: None,
                leg: None,
                commission: charged,
            });
        }
        sold
    }

    /// Returns the open quantity of the entries called `from` ("" = all).
    pub(crate) fn open_qty(&self, from: &str) -> f64 {
        self.lots
            .iter()
            .filter(|lot| from.is_empty() || lot.id == from)
            .map(|lot| lot.qty)
            .sum()
    }

    /// Executes an entry, order or close that triggered at `price`; returns
    /// the quantity filled.
    fn execute(&mut self, order: &Order, price: f64) -> f64 {
        self.execute_at_price(order, self.fill_price(order, price), None)
    }

    /// Executes `order` at the final price `price`; returns the quantity
    /// filled. `reversal_close` links an opening leg to its closing fill.
    pub(crate) fn execute_at_price(
        &mut self,
        order: &Order,
        price: f64,
        reversal_close: Option<usize>,
    ) -> f64 {
        let first = self.fills.len();
        let filled = self.execute_kind(order, price, reversal_close);
        self.tag_fills(first, order.kind, None);
        filled
    }

    /// Marks the fills from index `first` on as made by an order of `kind`
    /// (and exit `leg`), for the hosts' order-fill alerts.
    pub(crate) fn tag_fills(&mut self, first: usize, kind: OrderKind, leg: Option<ExitLeg>) {
        for fill in self.fills.iter_mut().skip(first) {
            fill.kind = Some(kind);
            fill.leg = leg;
        }
    }

    /// Executes `order` at `price` by its kind; returns the quantity filled.
    fn execute_kind(&mut self, order: &Order, price: f64, reversal_close: Option<usize>) -> f64 {
        match order.kind {
            OrderKind::Close => {
                let open = self.open_qty(&order.id);
                let qty = match order.qty {
                    Some(qty) => qty.min(open),
                    None => open * order.qty_percent / 100.0,
                };
                let all = if order.id.is_empty() {
                    "all"
                } else {
                    order.id.as_str()
                };
                let exit_id = format!("Close entry(s) order {all}");
                self.close_lots(&order.id, qty, price, &exit_id, &order.comment)
            }
            OrderKind::Entry => {
                let pos = self.position_size();
                let opposite = (pos > 0.0 && !order.long) || (pos < 0.0 && order.long);
                // strategy.risk.allow_entry_in: an entry the other way only
                // closes the position.
                if self
                    .risk
                    .rules
                    .allow_entry_in
                    .is_some_and(|direction| direction.is_long() != order.long)
                {
                    if opposite {
                        let open = self.open_qty("");
                        return self.close_lots("", open, price, &order.id, &order.comment);
                    }
                    return 0.0;
                }
                let close_index = self.fills.len();
                let mut filled = 0.0;
                if opposite {
                    // Reverse: TradingView checks the new position's
                    // margin against the equity the close leaves behind
                    // and rejects the whole reversal when it does not
                    // fit — the position is kept as is instead of being
                    // closed and left open.
                    //
                    // The rejection asymmetry, pinned by the 2026-12 TV
                    // parity diagnosis and the geometry tests in
                    // tests/emulator.rs: `need` scales with the fill
                    // price while `have` moves with the marked position,
                    // so a gap-up between the signal close and the fill
                    // open is what trips it. Fast crypto rejects at
                    // tick scale — the ETH run's golden-cross reversal
                    // filled one tick (0.01) above its 1997.07 signal
                    // close, need 9794.479 against have 9794.457, a
                    // +0.0218 gap over this epsilon (~1e-5) — while the
                    // BTC record rejects once on a real multi-dollar
                    // move: 2026-11-22 10:00 opened $2.99 above the
                    // 61,119.99 signal close, a +0.688 gap, and the TV
                    // fixture holds no entry there either. Both scales
                    // are TV-faithful; do not loosen this epsilon or
                    // the check without TV bar-level evidence — the BTC
                    // 319/319 lock is the guard.
                    let qty = order.qty.unwrap_or_else(|| self.default_qty(price));
                    let have = self.equity_at(price);
                    let need = qty * price * self.fx * self.props.margin_ratio(order.long);
                    if need > have + 1e-9 * have.abs().max(1.0) {
                        return 0.0;
                    }
                    // Close everything first.
                    let open = self.open_qty("");
                    filled += self.close_lots("", open, price, &order.id, &order.comment);
                } else if pos != 0.0 && self.lots.len() >= self.props.pyramiding.max(1) as usize {
                    // `pyramiding` is the most entries in one direction
                    // (0 and 1 both mean one).
                    return 0.0;
                }
                let mut qty = order.qty.unwrap_or_else(|| self.default_qty(price));
                if let Some(max) = self.risk.rules.max_position_size {
                    qty = qty.min(max - self.position_size().abs());
                }
                let reversal_close = (filled > 0.0).then_some(close_index).or(reversal_close);
                filled + self.open(order, qty, price, reversal_close)
            }
            OrderKind::Order => {
                let pos = self.position_size();
                let mut qty = order.qty.unwrap_or_else(|| self.default_qty(price));
                let close_index = self.fills.len();
                let mut filled = 0.0;
                // Against the position, an order reduces it first.
                if (pos > 0.0 && !order.long) || (pos < 0.0 && order.long) {
                    let reduce = qty.min(pos.abs());
                    filled += self.close_lots("", reduce, price, &order.id, &order.comment);
                    qty -= reduce;
                }
                if qty > EPS {
                    let reversal_close = (filled > 0.0).then_some(close_index).or(reversal_close);
                    filled += self.open(order, qty, price, reversal_close);
                }
                filled
            }
            OrderKind::Exit => 0.0,
        }
    }

    /// Applies the one-cancels-all effect of `order` filling `filled` to
    /// the waiting orders `others`.
    pub(crate) fn oca(order: &Order, filled: f64, others: &mut Vec<Order>) {
        if order.oca_name.is_empty() || filled <= 0.0 {
            return;
        }
        match order.oca_type {
            OcaType::None => {}
            OcaType::Cancel => others.retain(|other| other.oca_name != order.oca_name),
            OcaType::Reduce => {
                for other in others
                    .iter_mut()
                    .filter(|other| other.oca_name == order.oca_name)
                {
                    if let Some(qty) = other.qty.as_mut() {
                        *qty -= filled;
                    }
                }
                others.retain(|other| {
                    other.oca_name != order.oca_name || other.qty.is_none_or(|q| q > EPS)
                });
            }
        }
    }

    /// Tries the exit `order` on the path segment from `a` to `b`; returns
    /// the quantity closed. Moves its trailing stop when nothing fills.
    fn try_exit(&mut self, order: &mut Order, a: f64, b: f64) -> f64 {
        let Some(levels) = self.exit_levels(order) else {
            return 0.0;
        };
        if let Some((hit, leg)) = self.exit_hit(order, levels, a, b, None) {
            return self.fill_exit(order, hit.fill, levels.qty, !levels.long, leg);
        }
        Self::update_trail(self.props.mintick, Some(levels), order, a, b);
        0.0
    }

    /// Returns the leg of exit `order` that fills first on the way from `a`
    /// to `b`, and where. With a fill cursor, legs are ranked by where they
    /// trigger; otherwise by their fill price.
    pub(crate) fn exit_hit(
        &self,
        order: &Order,
        levels: ExitLevels,
        a: f64,
        b: f64,
        cursor: Option<&BarExecution>,
    ) -> Option<(PriceHit, ExitLeg)> {
        let buy = !levels.long;
        let trail_stop = order.trail_best.map(|best| {
            let offset = order.trail_offset.unwrap_or(0.0) * self.props.mintick;
            if levels.long {
                best - offset
            } else {
                best + offset
            }
        });
        let stop_hit = |stop| {
            path::trigger(None, Some(stop), buy, a, b).map(|p| PriceHit { tick: p, fill: p })
        };
        let target = levels.limit.and_then(|limit| match cursor {
            Some(cursor) => self.path_limit_hit(limit, buy, cursor, b),
            None => self.limit_hit(limit, buy, a, b),
        });
        let stop = levels.stop.and_then(stop_hit);
        let trail = trail_stop.and_then(stop_hit);
        [
            (target, ExitLeg::Target),
            (stop, ExitLeg::Stop),
            (trail, ExitLeg::Trail),
        ]
        .into_iter()
        .filter_map(|(hit, leg)| hit.map(|hit| (hit, leg)))
        .min_by(|x, y| {
            let distance =
                |hit: PriceHit| ((if cursor.is_some() { hit.tick } else { hit.fill }) - a).abs();
            distance(x.0).total_cmp(&distance(y.0))
        })
    }

    /// Fills `qty` of exit `order`'s `leg` at `price` (slipped for stops)
    /// for a side that buys when `buy`; returns the quantity closed.
    pub(crate) fn fill_exit(
        &mut self,
        order: &Order,
        price: f64,
        qty: f64,
        buy: bool,
        leg: ExitLeg,
    ) -> f64 {
        let price = if leg == ExitLeg::Target {
            price
        } else {
            self.slip(price, buy)
        };
        let comment = match leg {
            ExitLeg::Target if !order.comment_profit.is_empty() => &order.comment_profit,
            ExitLeg::Stop if !order.comment_loss.is_empty() => &order.comment_loss,
            ExitLeg::Trail if !order.comment_trailing.is_empty() => &order.comment_trailing,
            _ => &order.comment,
        };
        let comment = comment.clone();
        let first = self.fills.len();
        let sold = self.close_lots(&order.from_entry, qty, price, &order.id, &comment);
        self.tag_fills(first, OrderKind::Exit, Some(leg));
        sold
    }

    /// Moves the trailing stop of `order` (tick size `tick`) over the path
    /// segment from `a` to `b`: activates it once price reaches its level,
    /// then follows the best price.
    pub(crate) fn update_trail(
        tick: f64,
        levels: Option<ExitLevels>,
        order: &mut Order,
        a: f64,
        b: f64,
    ) {
        let Some(levels) = levels else {
            return;
        };
        if !order.has_trail() {
            return;
        }
        let long = levels.long;
        let points = order
            .trail_points
            .map(|points| levels.avg + sign(long) * points * tick);
        // Given both, the level price reaches first activates it.
        let activation = match (order.trail_price, points) {
            (Some(price), Some(points)) => {
                if long {
                    price.min(points)
                } else {
                    price.max(points)
                }
            }
            (Some(level), None) | (None, Some(level)) => level,
            (None, None) => return,
        };
        let best_here = if long { a.max(b) } else { a.min(b) };
        order.trail_best = match order.trail_best {
            Some(best) => Some(if long {
                best.max(best_here)
            } else {
                best.min(best_here)
            }),
            None if (long && best_here >= activation) || (!long && best_here <= activation) => {
                Some(best_here)
            }
            None => None,
        };
    }

    /// Returns the side, quantity, covered entries' average price, target
    /// and stop of exit `order`, or `None` when it covers no open entry.
    pub(crate) fn exit_levels(&self, order: &Order) -> Option<ExitLevels> {
        let lots: Vec<&Lot> = self
            .lots
            .iter()
            .filter(|lot| order.from_entry.is_empty() || lot.id == order.from_entry)
            .collect();
        let long = lots.first()?.long;
        // qty_percent is of the size entered (two 50% exits close it all);
        // an explicit qty wins.
        let open: f64 = lots.iter().map(|lot| lot.qty).sum();
        let entered: f64 = lots
            .iter()
            .map(|lot| {
                if lot.orig_qty > 0.0 {
                    lot.orig_qty
                } else {
                    lot.qty
                }
            })
            .sum();
        let qty = match order.qty {
            Some(qty) => qty.min(open),
            None => (entered * order.qty_percent / 100.0).min(open),
        };
        let avg = lots.iter().map(|lot| lot.qty * lot.price).sum::<f64>() / open;
        let tick = self.props.mintick;
        let dir = sign(long);
        let profit = order.profit_ticks.map(|ticks| avg + dir * ticks * tick);
        let loss = order.loss_ticks.map(|ticks| avg - dir * ticks * tick);
        // Both an absolute and a relative level: v6 uses the one price
        // reaches first (the nearer one); v5 the absolute one.
        let nearest = self.props.nearest_exit;
        let first = |absolute: Option<f64>, relative: Option<f64>, lower: bool| match (
            absolute, relative,
        ) {
            (Some(a), Some(r)) if nearest => Some(if lower { a.min(r) } else { a.max(r) }),
            (Some(a), _) => Some(a),
            (None, r) => r,
        };
        Some(ExitLevels {
            long,
            qty,
            avg,
            limit: first(order.limit, profit, long),
            stop: first(order.stop, loss, !long),
        })
    }

    /// Fills what was ordered on the previous bar against bar `index`,
    /// `bar`, along the standard four-point path.
    pub fn open_bar(&mut self, index: usize, bar: &Bar) {
        self.open_bar_on(index, bar, &Path::of(bar));
    }

    /// Fills what was ordered on the previous bar against bar `index`,
    /// `bar`, along its lower-timeframe bars `intrabar` (the bar magnifier;
    /// the standard path when `intrabar` is empty).
    pub fn open_bar_magnified(&mut self, index: usize, bar: &Bar, intrabar: &[Bar]) {
        self.open_bar_on(index, bar, &Path::magnified(bar, intrabar));
    }

    /// Fills what was ordered on the previous bar against bar `index`,
    /// `bar`, along `path`.
    fn open_bar_on(&mut self, index: usize, bar: &Bar, path: &Path) {
        self.bar = index;
        self.time_ms = bar.time_ms;
        self.mark = bar.close;
        // Market orders at the open.
        let pending = std::mem::take(&mut self.pending);
        let (market, mut waiting): (Vec<Order>, Vec<Order>) =
            pending.into_iter().partition(Order::is_market);
        for order in &market {
            if self.halted() {
                break;
            }
            let filled = self.execute(order, bar.open);
            Self::oca(order, filled, &mut waiting);
        }
        self.margin_call(bar.open);
        self.check_risk(bar.open);
        // Then stops, limits and exits along the intrabar path.
        for segment in 0..path.segments() {
            let (a, b) = path.segment(segment);
            if self.halted() {
                waiting.clear();
            }
            let mut k = 0;
            while k < waiting.len() {
                // An exit fills (or not); an entry or order that triggers is
                // used up even if pyramiding turns it away.
                let mut order = waiting[k].clone();
                let (done, filled) = if order.kind == OrderKind::Exit {
                    let closed = self.try_exit(&mut order, a, b);
                    waiting[k] = order.clone();
                    (closed > 0.0, closed)
                } else {
                    let hit = self.order_hit(&mut order, a, b);
                    waiting[k].armed = order.armed;
                    match hit {
                        Some(price) => (true, self.execute(&order, price)),
                        None => (false, 0.0),
                    }
                };
                if done {
                    let order = waiting.remove(k);
                    Self::oca(&order, filled, &mut waiting);
                } else {
                    k += 1;
                }
            }
            // Margin is checked at each point of the path, after the orders
            // that price passed on the way there.
            self.margin_call(b);
            self.check_risk(b);
        }
        // Unfilled orders (exits included) wait for later bars.
        self.pending = if self.halted() { Vec::new() } else { waiting };
        // Track run-up and drawdown of open entries.
        for lot in &mut self.lots {
            lot.hi = lot.hi.max(bar.high);
            lot.lo = lot.lo.min(bar.low);
        }
    }

    /// Ends bar `bar`: fills market orders at the close when the strategy
    /// processes orders on close (or `immediately`), checks the risk rules
    /// and records equity.
    pub fn close_bar(&mut self, bar: &Bar) {
        let process_on_close = self.props.process_orders_on_close;
        let now: Vec<Order> = self
            .pending
            .iter()
            .filter(|order| order.is_market() && (process_on_close || order.immediately))
            .cloned()
            .collect();
        if !now.is_empty() {
            self.pending.retain(|order| !now.contains(order));
            for order in &now {
                let filled = self.execute(order, bar.close);
                let mut rest = std::mem::take(&mut self.pending);
                Self::oca(order, filled, &mut rest);
                self.pending = rest;
            }
        }
        self.check_risk(bar.close);
        self.record_close(bar);
    }

    /// Folds close equity `equity` into the running peak, trough, maximum
    /// drawdown and maximum run-up.
    fn track_extremes(&mut self, equity: f64) {
        let capital = self.props.initial_capital;
        let (peak, trough) = match (self.peak, self.trough) {
            (Some(peak), Some(trough)) => (peak.max(equity), trough.min(equity)),
            _ => (equity.max(capital), equity.min(capital)),
        };
        self.max_drawdown = self.max_drawdown.max(peak - equity);
        self.max_runup = self.max_runup.max(equity - trough);
        if peak > 0.0 {
            self.max_drawdown_pct = self.max_drawdown_pct.max((peak - equity) / peak * 100.0);
        }
        if trough > 0.0 {
            self.max_runup_pct = self.max_runup_pct.max((equity - trough) / trough * 100.0);
        }
        self.peak = Some(peak);
        self.trough = Some(trough);
    }

    /// Records equity, its intrabar extremes and the position at the close
    /// of `bar`.
    pub(crate) fn record_close(&mut self, bar: &Bar) {
        self.last_close = bar.close;
        let equity = self.equity_at(bar.close);
        // Intrabar extremes of equity: open positions at the bar's high/low.
        let (at_high, at_low) = (self.equity_at(bar.high), self.equity_at(bar.low));
        self.track_extremes(equity);
        self.equity.push(equity);
        self.equity_hi.push(at_high.max(at_low).max(equity));
        self.equity_lo.push(at_high.min(at_low).min(equity));
        self.position.push(self.position_size());
    }

    /// Returns the index of the bar last opened.
    pub fn bar_index(&self) -> usize {
        self.bar
    }
}
