// SPDX-License-Identifier: AGPL-3.0-only
//! Deterministic simulated account behind strategy order intents.
//!
//! The rules match the Python runner's `Context.advance`: an intent queued on
//! one bar fills at the next bar's open, adjusted by adverse slippage and
//! charged commission; an intent the marked equity cannot pay for is
//! rejected; a newer intent on the same bar replaces the older one.

use crate::wire::{Bar, Fill, FillEffect, FillSide, Order, OrderAction, OrderStatus, Simulation};

/// Simulated cash, position and order book of one strategy run.
#[derive(Clone, Debug)]
pub(crate) struct Account {
    /// Commission and slippage settings.
    simulation: Simulation,
    /// Quote-asset cash.
    pub(crate) cash: f64,
    /// Signed base-asset position.
    pub(crate) position_size: f64,
    /// Protective stop of the open position, if its entry declared one.
    pub(crate) position_stop: Option<f64>,
    /// Profit target of the open position, if its entry declared one.
    pub(crate) position_target: Option<f64>,
    /// Target signed position of the intent waiting for the next open.
    pending: Option<f64>,
    /// Every queued order in bar order.
    pub(crate) orders: Vec<Order>,
    /// Every simulated fill.
    pub(crate) fills: Vec<Fill>,
    /// Orders refused for insufficient equity.
    pub(crate) rejected_orders: u64,
}

/// Returns 1 for a long, -1 for a short and 0 for a flat signed `value`.
fn sign(value: f64) -> i8 {
    i8::from(value > 0.0) - i8::from(value < 0.0)
}

impl Account {
    /// Returns a flat account funded according to `simulation`.
    pub(crate) fn new(simulation: Simulation) -> Self {
        Self {
            simulation,
            cash: simulation.initial_equity,
            position_size: 0.0,
            position_stop: None,
            position_target: None,
            pending: None,
            orders: Vec::new(),
            fills: Vec::new(),
            rejected_orders: 0,
        }
    }

    /// Returns the starting cash.
    pub(crate) fn initial_equity(&self) -> f64 {
        self.simulation.initial_equity
    }

    /// Returns cash plus the position marked at `price`.
    pub(crate) fn equity_at(&self, price: f64) -> f64 {
        self.cash + self.position_size * price
    }

    /// Returns the number of intents still waiting for a fill.
    pub(crate) fn unfilled_intents(&self) -> u64 {
        u64::from(self.pending.is_some())
    }

    /// Records `order` queued on `bar`, replacing an order queued earlier
    /// on the same bar, and makes it the pending intent.
    pub(crate) fn queue(&mut self, order: Order) {
        let desired = match order.action {
            OrderAction::Long => order.quantity,
            OrderAction::Short => -order.quantity,
            OrderAction::Close => 0.0,
        };
        match self.orders.last_mut() {
            Some(last) if last.time_ms == order.time_ms => *last = order,
            _ => self.orders.push(order),
        }
        self.pending = Some(desired);
    }

    /// Withdraws the intent queued on the bar starting at `time_ms`;
    /// returns whether there was one.
    pub(crate) fn cancel(&mut self, time_ms: i64) -> bool {
        match self.orders.last_mut() {
            Some(last) if last.time_ms == time_ms && self.pending.is_some() => {
                last.status = OrderStatus::Cancelled;
                self.pending = None;
                true
            }
            _ => false,
        }
    }

    /// Fills the pending intent at the open of the newly visible `bar`.
    pub(crate) fn advance(&mut self, bar: &Bar) {
        let Some(desired) = self.pending.take() else {
            return;
        };
        let Some(order) = self.orders.last_mut() else {
            return;
        };
        order.status = OrderStatus::Unchanged;
        let change = desired - self.position_size;
        if change == 0.0 {
            return;
        }
        let price = bar.open * (1.0 + (self.simulation.slippage_bps / 10_000.0).copysign(change));
        let fee = change.abs() * price * self.simulation.commission_bps / 10_000.0;
        let previous = self.position_size;
        let marked = self.cash + previous * bar.open;
        if desired != 0.0 && desired.abs() * price + fee > marked.max(0.0) {
            self.rejected_orders += 1;
            order.status = OrderStatus::Rejected;
            return;
        }
        order.status = OrderStatus::Filled;
        order.fill_time_ms = Some(bar.time_ms);
        if desired == 0.0 {
            self.position_stop = None;
            self.position_target = None;
        } else if sign(previous) != sign(desired) {
            self.position_stop = order.stop;
            self.position_target = order.target;
        }
        self.cash -= change * price + fee;
        self.position_size = desired;
        let effect =
            if desired == 0.0 || (previous * desired > 0.0 && desired.abs() < previous.abs()) {
                FillEffect::Exit
            } else if previous != 0.0 && previous * desired < 0.0 {
                FillEffect::Reversal
            } else {
                FillEffect::Entry
            };
        self.fills.push(Fill {
            time_ms: bar.time_ms,
            side: if change > 0.0 {
                FillSide::Buy
            } else {
                FillSide::Sell
            },
            quantity: change.abs(),
            price,
            fee,
            effect,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a pending order queued at `time_ms` for `action` and
    /// `quantity` with reference price 10.
    fn order(time_ms: i64, action: OrderAction, quantity: f64) -> Order {
        Order {
            time_ms,
            action,
            reference: 10.0,
            quantity,
            stop: Some(9.0),
            target: None,
            comment: String::new(),
            status: OrderStatus::Pending,
            fill_time_ms: None,
        }
    }

    /// Checks entry, reversal and exit fills with slippage and commission.
    #[test]
    fn intents_fill_at_the_next_open_with_costs() {
        let mut account = Account::new(Simulation {
            initial_equity: 1_000.0,
            commission_bps: 10.0,
            slippage_bps: 100.0,
        });
        account.queue(order(0, OrderAction::Long, 2.0));
        account.advance(&Bar::new(1, 10.0, 11.0, 9.0, 10.0, 1.0));
        assert_eq!(account.position_size, 2.0);
        assert_eq!(account.position_stop, Some(9.0));
        let fill = &account.fills[0];
        assert_eq!((fill.side, fill.effect), (FillSide::Buy, FillEffect::Entry));
        assert!((fill.price - 10.1).abs() < 1e-12);
        assert!((fill.fee - 2.0 * 10.1 * 0.001).abs() < 1e-12);
        account.queue(order(1, OrderAction::Short, 1.0));
        account.advance(&Bar::new(2, 10.0, 11.0, 9.0, 10.0, 1.0));
        assert_eq!(account.fills[1].effect, FillEffect::Reversal);
        account.queue(order(2, OrderAction::Close, 0.0));
        account.advance(&Bar::new(3, 10.0, 11.0, 9.0, 10.0, 1.0));
        assert_eq!(account.fills[2].effect, FillEffect::Exit);
        assert_eq!(account.position_size, 0.0);
        assert_eq!(account.position_stop, None);
        assert!(
            account
                .orders
                .iter()
                .all(|order| order.status == OrderStatus::Filled)
        );
    }

    /// Checks rejection for insufficient equity, unchanged repeats and
    /// cancellation on the queuing bar.
    #[test]
    fn unaffordable_repeated_and_cancelled_intents_do_not_fill() {
        let mut account = Account::new(Simulation::default());
        account.queue(order(0, OrderAction::Long, 10_000.0));
        account.advance(&Bar::new(1, 10.0, 10.0, 10.0, 10.0, 1.0));
        assert_eq!(account.orders[0].status, OrderStatus::Rejected);
        assert_eq!(account.rejected_orders, 1);
        account.queue(order(1, OrderAction::Close, 0.0));
        account.advance(&Bar::new(2, 10.0, 10.0, 10.0, 10.0, 1.0));
        assert_eq!(account.orders[1].status, OrderStatus::Unchanged);
        account.queue(order(2, OrderAction::Long, 1.0));
        assert!(account.cancel(2));
        assert!(!account.cancel(2));
        account.advance(&Bar::new(3, 10.0, 10.0, 10.0, 10.0, 1.0));
        assert_eq!(account.orders[2].status, OrderStatus::Cancelled);
        assert!(account.fills.is_empty());
        assert_eq!(account.unfilled_intents(), 0);
    }
}
