// SPDX-License-Identifier: MIT
//! One-way netted positions derived from fills.
//!
//! PnL is price difference times base quantity, in the quote currency.

use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::decimals::{fmt, fmt_optional, py_add, py_div, py_mul};
use crate::enums::{OrderMode, OrderSide};
use crate::ids;

/// Returns the deterministic id of the position of `account_id` in
/// `instrument_id` for `mode` (each mode has its own position).
pub fn position_id(account_id: &str, instrument_id: &str, mode: OrderMode) -> String {
    ids::stable_id("pos", &[account_id, instrument_id, mode.as_str()])
}

/// A net position; `signed_qty` > 0 is long, < 0 short.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    /// Deterministic id ([`position_id`]).
    pub position_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Account.
    pub account_id: String,
    /// Instrument.
    pub instrument_id: String,
    /// Order mode (positions never mix modes).
    pub mode: OrderMode,
    /// Signed base quantity.
    pub signed_qty: Decimal,
    /// Average entry price of the open quantity; `None` when flat.
    pub entry_price: Option<Decimal>,
    /// Cumulative realized PnL net of fees.
    pub realized_pnl: Decimal,
    /// Cumulative fees.
    pub fees_paid: Decimal,
    /// Leverage of the latest order that opened or increased it.
    pub leverage: Decimal,
    /// Last change, UTC epoch milliseconds; never moves backwards.
    pub updated_at_ms: i64,
    /// True when local state disagrees with the venue.
    pub unknown: bool,
}

impl Position {
    /// Returns a flat position of `tenant_id` in `instrument_id` on
    /// `account_id` for `mode`.
    pub fn flat(tenant_id: &str, account_id: &str, instrument_id: &str, mode: OrderMode) -> Self {
        Self {
            position_id: position_id(account_id, instrument_id, mode),
            tenant_id: tenant_id.to_owned(),
            account_id: account_id.to_owned(),
            instrument_id: instrument_id.to_owned(),
            mode,
            signed_qty: Decimal::ZERO,
            entry_price: None,
            realized_pnl: Decimal::ZERO,
            fees_paid: Decimal::ZERO,
            leverage: Decimal::ONE,
            updated_at_ms: 0,
            unknown: false,
        }
    }

    /// Returns the side label: `long`, `short` or `flat`.
    pub fn side(&self) -> &'static str {
        if self.signed_qty > Decimal::ZERO {
            "long"
        } else if self.signed_qty < Decimal::ZERO {
            "short"
        } else {
            "flat"
        }
    }

    /// Returns the absolute size in base units.
    pub fn quantity(&self) -> Decimal {
        self.signed_qty.abs()
    }

    /// Nets a fill of `quantity` on `side` at `price` with `fee` at
    /// `now_ms` into the position and returns the PnL it realized, net of
    /// the fee.
    ///
    /// A fill on the position's side (or into a flat position) increases it
    /// at the size-weighted entry; an opposite fill realizes PnL on the
    /// closed quantity at the old entry, and any remainder past zero opens
    /// the other side at the fill price. `leverage` is recorded when the
    /// fill opens or increases the position (`None` keeps it).
    pub fn apply_fill(
        &mut self,
        side: OrderSide,
        quantity: Decimal,
        price: Decimal,
        fee: Decimal,
        now_ms: i64,
        leverage: Option<Decimal>,
    ) -> Decimal {
        let delta = if side == OrderSide::Buy {
            quantity
        } else {
            -quantity
        };
        let mut realized = -fee;
        let current = self.signed_qty;
        if current.is_zero() || (current > Decimal::ZERO) == (delta > Decimal::ZERO) {
            let cost = py_mul(self.entry_price.unwrap_or(Decimal::ZERO), current.abs());
            let new_qty = current + delta;
            self.entry_price = Some(py_div(py_add(cost, py_mul(price, quantity)), new_qty.abs()));
            self.signed_qty = new_qty;
            if let Some(lev) = leverage {
                self.leverage = lev;
            }
        } else {
            let closing = current.abs().min(quantity);
            let entry = self.entry_price.unwrap_or(price);
            let direction = if current > Decimal::ZERO {
                Decimal::ONE
            } else {
                Decimal::NEGATIVE_ONE
            };
            realized += (price - entry) * closing * direction;
            let remainder = quantity - closing;
            let new_qty = current + delta;
            self.signed_qty = new_qty;
            if new_qty.is_zero() {
                self.entry_price = None;
            } else if remainder > Decimal::ZERO {
                self.entry_price = Some(price);
                if let Some(lev) = leverage {
                    self.leverage = lev;
                }
            }
        }
        self.realized_pnl += realized;
        self.fees_paid += fee;
        self.updated_at_ms = self.updated_at_ms.max(now_ms);
        realized
    }

    /// Computes the unrealized PnL at `mark`: zero when flat, `None` for an
    /// open position without a mark or entry price.
    pub fn unrealized_pnl(&self, mark: Option<Decimal>) -> Option<Decimal> {
        match (mark, self.entry_price) {
            (Some(mark), Some(entry)) => Some((mark - entry) * self.signed_qty),
            _ if self.signed_qty.is_zero() => Some(Decimal::ZERO),
            _ => None,
        }
    }

    /// Returns the margin in use: entry notional / leverage, 0 when flat.
    pub fn margin(&self) -> Decimal {
        self.entry_price.map_or(Decimal::ZERO, |entry| {
            py_div(py_mul(entry, self.quantity()), self.leverage)
        })
    }

    /// Serializes to the contract `Position` with `mark` at `now_ms`;
    /// `stale` flags the mark (an unknown position is always stale).
    pub fn to_contract(&self, mark: Option<Decimal>, now_ms: i64, stale: bool) -> Value {
        json!({
            "position_id": self.position_id,
            "account_id": self.account_id,
            "instrument_id": self.instrument_id,
            "side": self.side(),
            "quantity_base": fmt(self.quantity()),
            "entry_price": fmt_optional(self.entry_price),
            "mark_price": fmt_optional(mark),
            "unrealized_pnl": fmt_optional(self.unrealized_pnl(mark)),
            "realized_pnl": fmt(self.realized_pnl),
            "liquidation_price": null,
            "margin": fmt(self.margin()),
            "leverage": fmt(self.leverage),
            "funding_accrued": null,
            "mode": self.mode.as_str(),
            "stale": stale || self.unknown,
            "as_of_ms": now_ms,
        })
    }
}
