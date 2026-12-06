// SPDX-License-Identifier: MIT
//! Read-only market views consumed by risk and the OMS.
//!
//! Snapshots fetched from the market engine; the execution engine never
//! computes indicators. Quantities are in base units, prices in the quote
//! currency and times are UTC epoch milliseconds.

use rust_decimal::Decimal;

use crate::decimals::{HUNDRED, py_add, py_div, py_mul};
use crate::enums::{AssetClass, FeedState, InstrumentStatus, OrderSide};

/// Calendar id of markets that never close (contract `CalendarId`).
pub const CONTINUOUS_CALENDAR: &str = "24x7";

/// One rung of a price-dependent tick ladder (contract `TickStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TickStep {
    /// Prices at or above this move in `tick_size` steps.
    pub min_price: Decimal,
    /// Price increment.
    pub tick_size: Decimal,
}

/// One exchange session, open over `[open_ms, close_ms)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradingSession {
    /// Exchange-local trading date (`YYYY-MM-DD`).
    pub day: String,
    /// Session open.
    pub open_ms: i64,
    /// Session close (exclusive).
    pub close_ms: i64,
}

impl TradingSession {
    /// Checks whether `ts_ms` falls inside the session.
    pub const fn contains(&self, ts_ms: i64) -> bool {
        self.open_ms <= ts_ms && ts_ms < self.close_ms
    }
}

/// Precision and status of one venue instrument.
#[derive(Debug, Clone, PartialEq)]
pub struct InstrumentMeta {
    /// Canonical instrument id.
    pub instrument_id: String,
    /// Venue code.
    pub venue: String,
    /// Price increment.
    pub tick_size: Decimal,
    /// Quantity increment.
    pub lot_size: Decimal,
    /// Minimum order quantity.
    pub min_qty: Decimal,
    /// Trading status.
    pub status: InstrumentStatus,
    /// Base units per contract.
    pub contract_multiplier: Decimal,
    /// Minimum order notional in the quote currency, if any.
    pub min_notional: Option<Decimal>,
    /// Maximum order quantity, if any.
    pub max_qty: Option<Decimal>,
    /// Venue leverage cap, if known.
    pub max_leverage: Option<Decimal>,
    /// Quote currency.
    pub quote: String,
    /// Session calendar id (`24x7` for crypto).
    pub calendar: String,
    /// Listing exchange of a security, if any.
    pub listing_exchange: Option<String>,
    /// Price-dependent ticks; empty when `tick_size` applies everywhere.
    pub tick_ladder: Vec<TickStep>,
    /// Daily limit from the reference price in percent, if limited.
    pub price_limit_pct: Option<Decimal>,
    /// Shares per board lot, if orders are in lots.
    pub board_lot: Option<Decimal>,
    /// Asset class.
    pub asset_class: AssetClass,
}

impl InstrumentMeta {
    /// Returns metadata for `instrument_id` on `venue` with `tick_size`,
    /// `lot_size`, `min_qty` and `status`, and the Python defaults for the
    /// other fields.
    pub fn new(
        instrument_id: &str,
        venue: &str,
        tick_size: Decimal,
        lot_size: Decimal,
        min_qty: Decimal,
        status: InstrumentStatus,
    ) -> Self {
        Self {
            instrument_id: instrument_id.to_owned(),
            venue: venue.to_owned(),
            tick_size,
            lot_size,
            min_qty,
            status,
            contract_multiplier: Decimal::ONE,
            min_notional: None,
            max_qty: None,
            max_leverage: None,
            quote: "USD".to_owned(),
            calendar: CONTINUOUS_CALENDAR.to_owned(),
            listing_exchange: None,
            tick_ladder: Vec::new(),
            price_limit_pct: None,
            board_lot: None,
            asset_class: AssetClass::Unknown,
        }
    }

    /// Returns the middle part of the `venue:market_type:symbol` id, or `""`.
    pub fn market_type(&self) -> &str {
        let parts: Vec<&str> = self.instrument_id.splitn(3, ':').collect();
        if parts.len() == 3 { parts[1] } else { "" }
    }

    /// Whether the market never closes (`24x7` calendar).
    pub fn continuous(&self) -> bool {
        self.calendar == CONTINUOUS_CALENDAR
    }

    /// Returns the tick that applies at `price`: the tick of the highest
    /// ladder rung at or below it, else `tick_size`.
    pub fn tick_for(&self, price: Decimal) -> Decimal {
        let mut ladder = self.tick_ladder.clone();
        ladder.sort();
        let mut tick = self.tick_size;
        for step in ladder {
            if price >= step.min_price {
                tick = step.tick_size;
            }
        }
        tick
    }
}

/// The latest prices of an instrument, with provenance.
#[derive(Debug, Clone, PartialEq)]
pub struct MarketQuote {
    /// Canonical instrument id.
    pub instrument_id: String,
    /// Provenance of the snapshot.
    pub feed_state: FeedState,
    /// Observation time.
    pub as_of_ms: i64,
    /// Mark price, if known.
    pub mark: Option<Decimal>,
    /// Last trade price, if known.
    pub last: Option<Decimal>,
    /// Best bid, if known.
    pub best_bid: Option<Decimal>,
    /// Best ask, if known.
    pub best_ask: Option<Decimal>,
}

impl MarketQuote {
    /// Returns the snapshot age at `now_ms`; 0 when it is in the future.
    pub fn age_ms(&self, now_ms: i64) -> i64 {
        (now_ms - self.as_of_ms).max(0)
    }

    /// Returns the mark, else the last trade, else the bid/ask mid.
    pub fn reference_price(&self) -> Option<Decimal> {
        if self.mark.is_some() {
            return self.mark;
        }
        if self.last.is_some() {
            return self.last;
        }
        match (self.best_bid, self.best_ask) {
            (Some(bid), Some(ask)) => Some((bid + ask) / Decimal::TWO),
            _ => None,
        }
    }

    /// Returns the bid/ask spread in percent of a positive mid.
    pub fn spread_pct(&self) -> Option<Decimal> {
        let (bid, ask) = (self.best_bid?, self.best_ask?);
        let mid = (bid + ask) / Decimal::TWO;
        if mid <= Decimal::ZERO {
            return None;
        }
        Some((ask - bid) / mid * HUNDRED)
    }
}

/// Order book levels as `(price, quantity)` pairs, best first.
#[derive(Debug, Clone, PartialEq)]
pub struct BookView {
    /// Canonical instrument id.
    pub instrument_id: String,
    /// Bid levels, descending.
    pub bids: Vec<(Decimal, Decimal)>,
    /// Ask levels, ascending.
    pub asks: Vec<(Decimal, Decimal)>,
    /// Snapshot time.
    pub as_of_ms: i64,
    /// True when the book failed validation or aged out.
    pub stale: bool,
}

impl BookView {
    /// Returns the levels a taker on `side` consumes.
    fn levels(&self, side: OrderSide) -> &[(Decimal, Decimal)] {
        match side {
            OrderSide::Buy => &self.asks,
            OrderSide::Sell => &self.bids,
        }
    }

    /// Computes the volume-weighted average fill price of a market order
    /// for `quantity` on `side`; `None` when the book is too thin or the
    /// quantity is not positive.
    pub fn walk(&self, side: OrderSide, quantity: Decimal) -> Option<Decimal> {
        if quantity <= Decimal::ZERO {
            return None;
        }
        let mut remaining = quantity;
        let mut cost = Decimal::ZERO;
        for (price, size) in self.levels(side) {
            let take = remaining.min(*size);
            cost = py_add(cost, py_mul(take, *price));
            remaining -= take;
            if remaining <= Decimal::ZERO {
                return Some(py_div(cost, quantity));
            }
        }
        None
    }

    /// Estimates the slippage of a market order for `quantity` on `side`
    /// versus the best level, in percent.
    pub fn slippage_pct(&self, side: OrderSide, quantity: Decimal) -> Option<Decimal> {
        let levels = self.levels(side);
        if levels.is_empty() || quantity <= Decimal::ZERO {
            return None;
        }
        let average = self.walk(side, quantity)?;
        let best = levels[0].0;
        Some((average - best).abs() / best * HUNDRED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::d;

    /// Picks the highest ladder rung at or below a price.
    #[test]
    fn tick_ladder() {
        let mut meta = InstrumentMeta::new(
            "twse:stock:2330",
            "twse",
            d("0.01"),
            d("1"),
            d("1"),
            InstrumentStatus::Trading,
        );
        meta.tick_ladder = vec![
            TickStep {
                min_price: d("50"),
                tick_size: d("0.1"),
            },
            TickStep {
                min_price: d("10"),
                tick_size: d("0.05"),
            },
        ];
        assert_eq!(meta.tick_for(d("5")), d("0.01"));
        assert_eq!(meta.tick_for(d("10")), d("0.05"));
        assert_eq!(meta.tick_for(d("75")), d("0.1"));
        assert_eq!(meta.market_type(), "stock");
    }

    /// Walks the book and estimates slippage.
    #[test]
    fn book_walk() {
        let book = BookView {
            instrument_id: "x".into(),
            bids: vec![(d("99"), d("1"))],
            asks: vec![(d("100"), d("1")), (d("102"), d("1"))],
            as_of_ms: 0,
            stale: false,
        };
        assert_eq!(book.walk(OrderSide::Buy, d("2")), Some(d("101")));
        assert_eq!(book.walk(OrderSide::Buy, d("3")), None);
        assert_eq!(book.walk(OrderSide::Buy, d("0")), None);
        assert_eq!(book.slippage_pct(OrderSide::Buy, d("2")), Some(d("1")));
        assert_eq!(book.slippage_pct(OrderSide::Sell, d("5")), None);
    }

    /// Prefers mark, then last, then mid; spread needs both sides.
    #[test]
    fn quote_reference_and_spread() {
        let mut quote = MarketQuote {
            instrument_id: "x".into(),
            feed_state: FeedState::Live,
            as_of_ms: 10,
            mark: None,
            last: None,
            best_bid: Some(d("99")),
            best_ask: Some(d("101")),
        };
        assert_eq!(quote.reference_price(), Some(d("100")));
        assert_eq!(quote.spread_pct(), Some(d("2")));
        quote.last = Some(d("100.5"));
        assert_eq!(quote.reference_price(), Some(d("100.5")));
        assert_eq!(quote.age_ms(5), 0);
        assert_eq!(quote.age_ms(15), 5);
    }
}
