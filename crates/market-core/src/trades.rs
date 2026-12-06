// SPDX-License-Identifier: MIT
//! Public trades, their de-duplication and the coverage of a trade fetch,
//! as the Python service's `joseph.market_data.domain.trades` defines them.
//!
//! A [`TradeCoverage`] states which venue-time interval a set of trades
//! describes completely. Seconds bars may only be built, and empty seconds
//! filled, inside coverage, so a disconnect or a page cap never turns into
//! a fabricated quiet period.

use rust_decimal::Decimal;
use std::collections::{HashSet, VecDeque};

/// Taker side of a trade as the venue reports it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AggressorSide {
    /// The buyer took liquidity.
    Buy,
    /// The seller took liquidity.
    Sell,
    /// The venue publishes no aggressor side for this trade.
    Unknown,
}

/// One public trade, or one venue record aggregating several fills.
#[derive(Clone, Debug, PartialEq)]
pub struct Trade {
    /// Venue trade ID, unique per instrument.
    pub trade_id: String,
    /// Venue time in UTC epoch milliseconds.
    pub ts_ms: u64,
    /// Local receipt time in UTC epoch milliseconds.
    pub received_at_ms: u64,
    /// Trade price in the quote asset.
    pub price: Decimal,
    /// Quantity in the base asset.
    pub quantity: Decimal,
    /// Quote notional when the venue publishes it.
    pub quote_quantity: Option<Decimal>,
    /// Taker side.
    pub side: AggressorSide,
    /// True when the record aggregates several fills, so it counts no trades.
    pub aggregated: bool,
}

/// Trades known to be complete over `[from_ms, to_ms)` of venue time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TradeCoverage {
    /// Every public trade of the interval, ascending by venue time.
    pub trades: Vec<Trade>,
    /// Inclusive start of the complete interval in epoch milliseconds.
    pub from_ms: u64,
    /// Exclusive end of the complete interval in epoch milliseconds.
    pub to_ms: u64,
}

impl TradeCoverage {
    /// Returns an empty coverage at `at_ms`, which proves nothing.
    pub fn empty(at_ms: u64) -> Self {
        Self {
            trades: Vec::new(),
            from_ms: at_ms,
            to_ms: at_ms,
        }
    }
}

/// Returns `trades` sorted by venue time, keeping venue order within one
/// millisecond.
pub fn sort_trades(mut trades: Vec<Trade>) -> Vec<Trade> {
    trades.sort_by_key(|trade| trade.ts_ms);
    trades
}

/// Builds the coverage of an oldest-first paging result: `trades` collected
/// forwards from `start_ms` towards `end_ms`, `complete` when paging reached
/// `end_ms`. An incomplete result covers up to the last whole millisecond,
/// since paging may have cut through the newest one.
pub fn coverage_from_prefix(
    trades: Vec<Trade>,
    start_ms: u64,
    end_ms: u64,
    complete: bool,
) -> TradeCoverage {
    let inside: Vec<Trade> = trades
        .into_iter()
        .filter(|trade| start_ms <= trade.ts_ms && trade.ts_ms < end_ms)
        .collect();
    if complete {
        return TradeCoverage {
            trades: inside,
            from_ms: start_ms,
            to_ms: end_ms,
        };
    }
    let Some(last_ms) = inside.last().map(|trade| trade.ts_ms) else {
        return TradeCoverage::empty(start_ms);
    };
    TradeCoverage {
        trades: inside
            .into_iter()
            .filter(|trade| trade.ts_ms < last_ms)
            .collect(),
        from_ms: start_ms,
        to_ms: last_ms,
    }
}

/// Builds the coverage of a newest-first paging result: `trades` collected
/// backwards from `end_ms` towards `start_ms`, `complete` when paging reached
/// `start_ms`. An incomplete result covers from the first whole millisecond,
/// since paging may have cut through the oldest one.
pub fn coverage_from_suffix(
    trades: Vec<Trade>,
    start_ms: u64,
    end_ms: u64,
    complete: bool,
) -> TradeCoverage {
    let inside: Vec<Trade> = trades
        .into_iter()
        .filter(|trade| start_ms <= trade.ts_ms && trade.ts_ms < end_ms)
        .collect();
    if complete {
        return TradeCoverage {
            trades: inside,
            from_ms: start_ms,
            to_ms: end_ms,
        };
    }
    let Some(first_ms) = inside.first().map(|trade| trade.ts_ms) else {
        return TradeCoverage::empty(end_ms);
    };
    TradeCoverage {
        trades: inside
            .into_iter()
            .filter(|trade| trade.ts_ms > first_ms)
            .collect(),
        from_ms: first_ms + 1,
        to_ms: end_ms,
    }
}

/// Bounded set of recently seen trade IDs; the oldest is forgotten first.
pub struct RecentIds {
    /// Largest number of remembered IDs.
    capacity: usize,
    /// IDs in the order they were first seen.
    order: VecDeque<String>,
    /// Remembered IDs.
    ids: HashSet<String>,
}

impl RecentIds {
    /// Returns an empty set remembering at most `capacity` IDs (at least one).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::new(),
            ids: HashSet::new(),
        }
    }

    /// Returns whether `trade_id` was seen recently.
    pub fn contains(&self, trade_id: &str) -> bool {
        self.ids.contains(trade_id)
    }

    /// Remembers `trade_id` and returns true when it is new.
    pub fn add(&mut self, trade_id: &str) -> bool {
        if self.ids.contains(trade_id) {
            return false;
        }
        self.ids.insert(trade_id.to_owned());
        self.order.push_back(trade_id.to_owned());
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.ids.remove(&oldest);
            }
        }
        true
    }

    /// Returns the `trades` whose ID is new, in input order, remembering them.
    pub fn fresh(&mut self, trades: Vec<Trade>) -> Vec<Trade> {
        trades
            .into_iter()
            .filter(|trade| self.add(&trade.trade_id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Builds a trade `id` at `ts_ms` for the paging vectors.
    fn trade(id: &str, ts_ms: u64) -> Trade {
        Trade {
            trade_id: id.to_owned(),
            ts_ms,
            received_at_ms: ts_ms,
            price: Decimal::ONE,
            quantity: Decimal::ONE,
            quote_quantity: None,
            side: AggressorSide::Buy,
            aggregated: false,
        }
    }

    /// Matches Python's prefix and suffix coverage on the recorded vectors.
    #[test]
    fn pages_like_python() {
        let fixture: Value =
            serde_json::from_str(include_str!("../fixtures/trade-bars.json")).unwrap();
        let all = [
            trade("p1", 1_000),
            trade("p2", 1_500),
            trade("p3", 1_500),
            trade("p4", 2_000),
            trade("p5", 2_000),
        ];
        for case in fixture["paging_cases"].as_array().unwrap() {
            let ids: Vec<&str> = case["trade_ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap())
                .collect();
            let subset: Vec<Trade> = all
                .iter()
                .filter(|t| ids.contains(&t.trade_id.as_str()))
                .cloned()
                .collect();
            let start = case["start_ms"].as_u64().unwrap();
            let end = case["end_ms"].as_u64().unwrap();
            let complete = case["complete"].as_bool().unwrap();
            let coverage = if case["kind"] == "prefix" {
                coverage_from_prefix(subset, start, end, complete)
            } else {
                coverage_from_suffix(subset, start, end, complete)
            };
            let covered: Vec<Value> = coverage
                .trades
                .iter()
                .map(|t| Value::from(t.trade_id.clone()))
                .collect();
            assert_eq!(Value::from(covered), case["covered_ids"], "{case}");
            assert_eq!(coverage.from_ms, case["from_ms"].as_u64().unwrap());
            assert_eq!(coverage.to_ms, case["to_ms"].as_u64().unwrap());
        }
    }

    /// Forgets the oldest IDs beyond the capacity.
    #[test]
    fn bounds_recent_ids() {
        let mut ids = RecentIds::new(2);
        assert!(ids.add("a") && ids.add("b") && !ids.add("a"));
        assert!(ids.add("c"));
        assert!(!ids.contains("a") && ids.contains("b"));
        let fresh = ids.fresh(vec![trade("c", 1), trade("d", 2)]);
        assert_eq!(fresh.len(), 1);
    }
}
