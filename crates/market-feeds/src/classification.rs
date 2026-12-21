// SPDX-License-Identifier: MIT
//! Trade-side classification for markets without an aggressor flag, ported
//! rule for rule from the Python service's
//! `joseph.market_data.domain.classification`.
//!
//! Stock exchanges publish trades and quotes but not which side initiated a
//! trade, so buy volume is *classified* (`BuyVolumeMethod::Classified`):
//!
//! * **Quote rule:** a trade priced above the prevailing quote midpoint is a
//!   buy, below it a sell; at the midpoint, or without a valid two-sided
//!   quote (a side missing, locked or crossed), it is unclassified.
//! * **Tick test:** a trade priced above the most recent *different* earlier
//!   trade price (an uptick or zero-uptick) is a buy, below it (a downtick or
//!   zero-downtick) a sell; without an earlier different price it is
//!   unclassified.
//! * **Lee-Ready** (Lee and Ready, 1991): the quote rule against the
//!   prevailing quote, falling back to the tick test at the midpoint or
//!   without a valid quote.
//!
//! "Prevailing" means the last quote in force *before* the trade; callers
//! choose it (the adapters use the newest quote stamped strictly earlier than
//! the trade). Classification is an estimate: it is never reported as a
//! venue-published aggressor side.

use joseph_market_core::trades::AggressorSide;
use rust_decimal::Decimal;

/// Checks that a quote has both sides and is neither locked nor crossed.
///
/// # Args
///
/// - `bid`: best bid, None or `<= 0` when absent.
/// - `ask`: best ask, None or `<= 0` when absent.
///
/// # Returns
///
/// True when `0 < bid < ask`.
pub(crate) fn valid_quote(bid: Option<Decimal>, ask: Option<Decimal>) -> bool {
    match (bid, ask) {
        (Some(bid), Some(ask)) => bid > Decimal::ZERO && bid < ask,
        _ => false,
    }
}

/// Classifies a trade against the quote midpoint.
///
/// # Args
///
/// - `price`: trade price.
/// - `bid`: prevailing best bid.
/// - `ask`: prevailing best ask.
///
/// # Returns
///
/// Buy above the midpoint, Sell below it, Unknown at the midpoint or without
/// a valid quote.
pub(crate) fn quote_rule(
    price: Decimal,
    bid: Option<Decimal>,
    ask: Option<Decimal>,
) -> AggressorSide {
    let (Some(bid), Some(ask)) = (bid, ask) else {
        return AggressorSide::Unknown;
    };
    if !valid_quote(Some(bid), Some(ask)) {
        return AggressorSide::Unknown;
    }
    // Twice the price against bid + ask: the midpoint test without a division.
    let doubled = price * Decimal::TWO;
    let sum = bid + ask;
    if doubled > sum {
        AggressorSide::Buy
    } else if doubled < sum {
        AggressorSide::Sell
    } else {
        AggressorSide::Unknown
    }
}

/// Classifies a trade against the last different earlier price.
///
/// # Args
///
/// - `price`: trade price.
/// - `reference`: most recent earlier trade price that differs from `price`,
///   None when there is none.
///
/// # Returns
///
/// Buy on an uptick or zero-uptick, Sell on a downtick or zero-downtick,
/// Unknown without a reference.
pub(crate) fn tick_test(price: Decimal, reference: Option<Decimal>) -> AggressorSide {
    match reference {
        None => AggressorSide::Unknown,
        Some(reference) if reference == price => AggressorSide::Unknown,
        Some(reference) if price > reference => AggressorSide::Buy,
        Some(_) => AggressorSide::Sell,
    }
}

/// Classifies a trade with the Lee-Ready algorithm.
///
/// # Args
///
/// - `price`: trade price.
/// - `bid`: prevailing best bid.
/// - `ask`: prevailing best ask.
/// - `reference`: last different earlier trade price for the tick test.
///
/// # Returns
///
/// The quote-rule side, else the tick-test side, else Unknown.
pub(crate) fn lee_ready(
    price: Decimal,
    bid: Option<Decimal>,
    ask: Option<Decimal>,
    reference: Option<Decimal>,
) -> AggressorSide {
    let side = quote_rule(price, bid, ask);
    if side != AggressorSide::Unknown {
        return side;
    }
    tick_test(price, reference)
}

/// Remembers trade prices for the tick test.
#[derive(Clone, Debug, Default)]
pub(crate) struct TickTracker {
    /// Most recent trade price.
    last: Option<Decimal>,
    /// Most recent price that differs from `last`.
    previous_distinct: Option<Decimal>,
}

impl TickTracker {
    /// Returns the last earlier price different from `price`.
    ///
    /// # Args
    ///
    /// - `price`: price of the trade being classified.
    ///
    /// # Returns
    ///
    /// Reference price, or None when every earlier trade printed at `price`
    /// (or there was none).
    pub(crate) fn reference(&self, price: Decimal) -> Option<Decimal> {
        match self.last {
            None => None,
            Some(last) => Some(if last != price {
                last
            } else {
                self.previous_distinct?
            }),
        }
    }

    /// Records a trade price.
    ///
    /// # Args
    ///
    /// - `price`: trade price.
    pub(crate) fn observe(&mut self, price: Decimal) {
        if let Some(last) = self.last
            && last != price
        {
            self.previous_distinct = Some(last);
        }
        self.last = Some(price);
    }
}

/// Stateful Lee-Ready classifier for one instrument's trade sequence.
#[derive(Clone, Debug, Default)]
pub(crate) struct LeeReadyClassifier {
    /// Tick-test memory.
    pub ticks: TickTracker,
    /// Trades classified by the quote rule.
    pub by_quote: u64,
    /// Trades classified by the tick test.
    pub by_tick: u64,
    /// Trades neither rule could classify.
    pub unclassified: u64,
}

impl LeeReadyClassifier {
    /// Classifies the next trade of the sequence.
    ///
    /// # Args
    ///
    /// - `price`: trade price.
    /// - `bid`: best bid prevailing before the trade.
    /// - `ask`: best ask prevailing before the trade.
    ///
    /// # Returns
    ///
    /// The classified side.
    pub fn classify(
        &mut self,
        price: Decimal,
        bid: Option<Decimal>,
        ask: Option<Decimal>,
    ) -> AggressorSide {
        let side = quote_rule(price, bid, ask);
        if side != AggressorSide::Unknown {
            self.by_quote += 1;
        } else {
            let side = tick_test(price, self.ticks.reference(price));
            if side == AggressorSide::Unknown {
                self.unclassified += 1;
            } else {
                self.by_tick += 1;
            }
            self.ticks.observe(price);
            return side;
        }
        self.ticks.observe(price);
        side
    }

    /// Forgets the price history (e.g. at a new session or a gap).
    pub fn reset(&mut self) {
        self.ticks = TickTracker::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses a decimal string.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Missing, zero, locked and crossed quotes are invalid.
    #[test]
    fn valid_quote_needs_two_uncrossed_sides() {
        assert!(valid_quote(Some(dec("10.00")), Some(dec("10.02"))));
        assert!(!valid_quote(Some(dec("10.00")), Some(dec("10.00"))));
        assert!(!valid_quote(Some(dec("10.02")), Some(dec("10.00"))));
        assert!(!valid_quote(Some(Decimal::ZERO), Some(dec("10.00"))));
        assert!(!valid_quote(None, Some(dec("10.00"))));
        assert!(!valid_quote(Some(dec("10.00")), None));
    }

    /// Above the midpoint is a buy, below a sell, at it unclassified.
    #[test]
    fn quote_rule_compares_with_the_midpoint() {
        assert_eq!(
            quote_rule(dec("10.02"), Some(dec("10.00")), Some(dec("10.02"))),
            AggressorSide::Buy
        );
        assert_eq!(
            quote_rule(dec("10.015"), Some(dec("10.00")), Some(dec("10.02"))),
            AggressorSide::Buy
        );
        assert_eq!(
            quote_rule(dec("10.01"), Some(dec("10.00")), Some(dec("10.02"))),
            AggressorSide::Unknown
        );
        assert_eq!(
            quote_rule(dec("10.005"), Some(dec("10.00")), Some(dec("10.02"))),
            AggressorSide::Sell
        );
        assert_eq!(
            quote_rule(dec("9.99"), Some(dec("10.00")), Some(dec("10.02"))),
            AggressorSide::Sell
        );
    }

    /// A locked quote classifies nothing.
    #[test]
    fn quote_rule_without_valid_quote_is_unknown() {
        assert_eq!(
            quote_rule(
                Decimal::from(5),
                Some(Decimal::from(5)),
                Some(Decimal::from(5))
            ),
            AggressorSide::Unknown
        );
    }

    /// Upticks buy, downticks sell, no reference is unknown.
    #[test]
    fn tick_test_compares_with_the_last_different_price() {
        assert_eq!(
            tick_test(dec("10.01"), Some(dec("10.00"))),
            AggressorSide::Buy
        );
        assert_eq!(
            tick_test(dec("9.99"), Some(dec("10.00"))),
            AggressorSide::Sell
        );
        assert_eq!(
            tick_test(dec("10.00"), Some(dec("10.00"))),
            AggressorSide::Unknown
        );
        assert_eq!(tick_test(dec("10.00"), None), AggressorSide::Unknown);
    }

    /// Off-midpoint trades use the quote rule; midpoint trades the tick test.
    #[test]
    fn lee_ready_uses_quote_rule_then_tick_test() {
        let bid = Some(dec("10.00"));
        let ask = Some(dec("10.02"));
        assert_eq!(
            lee_ready(dec("10.02"), bid, ask, Some(dec("10.05"))),
            AggressorSide::Buy
        );
        assert_eq!(
            lee_ready(dec("10.01"), bid, ask, Some(dec("10.00"))),
            AggressorSide::Buy
        );
        assert_eq!(
            lee_ready(dec("10.01"), bid, ask, Some(dec("10.02"))),
            AggressorSide::Sell
        );
        assert_eq!(
            lee_ready(dec("10.01"), None, None, None),
            AggressorSide::Unknown
        );
    }

    /// Zero ticks keep the previous different price as the reference.
    #[test]
    fn tick_tracker_remembers_zero_ticks() {
        let mut ticks = TickTracker::default();
        assert_eq!(ticks.reference(dec("10")), None);
        ticks.observe(dec("10"));
        assert_eq!(ticks.reference(dec("10")), None);
        assert_eq!(ticks.reference(dec("11")), Some(dec("10")));
        ticks.observe(dec("11"));
        ticks.observe(dec("11"));
        assert_eq!(ticks.reference(dec("11")), Some(dec("10")));
        assert_eq!(ticks.reference(dec("12")), Some(dec("11")));
    }

    /// The classifier counts each rule's trades; reset forgets the last tick.
    #[test]
    fn classifier_counts_rules_and_resets() {
        let mut classifier = LeeReadyClassifier::default();
        let bid = Some(dec("10.00"));
        let ask = Some(dec("10.02"));
        assert_eq!(
            classifier.classify(dec("10.01"), bid, ask),
            AggressorSide::Unknown
        );
        assert_eq!(
            classifier.classify(dec("10.02"), bid, ask),
            AggressorSide::Buy
        );
        assert_eq!(
            classifier.classify(dec("10.01"), bid, ask),
            AggressorSide::Sell
        );
        assert_eq!(
            classifier.classify(dec("10.01"), None, None),
            AggressorSide::Sell
        );
        assert_eq!((classifier.by_quote, classifier.by_tick), (1, 2));
        assert_eq!(classifier.unclassified, 1);
        classifier.reset();
        assert_eq!(
            classifier.classify(dec("10.01"), None, None),
            AggressorSide::Unknown
        );
    }
}
