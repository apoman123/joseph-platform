// SPDX-License-Identifier: AGPL-3.0-only
//! Deterministic in-memory market gateway with settable marks.
//!
//! Port of Python `adapters/market_static.StaticMarketDataGateway`: starts
//! with the mock perpetuals BTC (95000), ETH (3400) and SOL (180) at DEMO
//! provenance; unpinned quotes follow the clock and books are synthesized
//! as up to 20 one-tick levels of 1000 lots per side.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use rust_decimal::Decimal;

use crate::decimals;
use crate::domain::market::{
    BookView, CONTINUOUS_CALENDAR, InstrumentMeta, MarketQuote, TradingSession,
};
use crate::enums::{FeedState, InstrumentStatus};
use crate::memory::lock;
use crate::ports::{Clock, MarketData, PortResult};

/// Canonical id of the mock BTC perpetual.
pub const MOCK_BTC: &str = "mock:perp:BTCUSD";
/// Canonical id of the mock ETH perpetual.
pub const MOCK_ETH: &str = "mock:perp:ETHUSD";
/// Canonical id of the mock SOL perpetual.
pub const MOCK_SOL: &str = "mock:perp:SOLUSD";

/// Mutable state of [`DemoMarket`].
#[derive(Debug)]
struct DemoState {
    /// Instrument metadata by id.
    instruments: BTreeMap<String, InstrumentMeta>,
    /// Quotes by instrument.
    quotes: BTreeMap<String, MarketQuote>,
    /// Instruments whose quote time is fixed.
    pinned: BTreeSet<String>,
    /// Instruments whose book is flagged stale.
    stale_books: BTreeSet<String>,
    /// Sessions by calendar, sorted by open.
    calendars: BTreeMap<String, Vec<TradingSession>>,
    /// Previous closes by instrument.
    closes: BTreeMap<String, Decimal>,
    /// Provenance reported on quotes.
    feed_state: FeedState,
    /// When set, every call returns `None`.
    unavailable: bool,
}

/// Deterministic market gateway with settable marks.
pub struct DemoMarket {
    /// Time source.
    clock: Arc<dyn Clock>,
    /// State.
    state: Mutex<DemoState>,
}

impl std::fmt::Debug for DemoMarket {
    /// Writes the type name only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DemoMarket").finish_non_exhaustive()
    }
}

/// Returns the metadata of mock perpetual `instrument_id` with `tick`,
/// `lot` (also the minimum quantity) and `max_leverage`, minimum
/// notional 5.
fn mock_instrument(
    instrument_id: &str,
    tick: Decimal,
    lot: Decimal,
    max_leverage: i64,
) -> InstrumentMeta {
    let mut meta = InstrumentMeta::new(
        instrument_id,
        "mock",
        tick,
        lot,
        lot,
        InstrumentStatus::Trading,
    );
    meta.min_notional = Some(Decimal::from(5));
    meta.max_leverage = Some(Decimal::from(max_leverage));
    meta
}

impl DemoMarket {
    /// Returns the gateway with the mock instruments, quoting at `clock`.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        let market = Self {
            clock,
            state: Mutex::new(DemoState {
                instruments: BTreeMap::new(),
                quotes: BTreeMap::new(),
                pinned: BTreeSet::new(),
                stale_books: BTreeSet::new(),
                calendars: BTreeMap::new(),
                closes: BTreeMap::new(),
                feed_state: FeedState::Demo,
                unavailable: false,
            }),
        };
        let mocks = [
            (MOCK_BTC, Decimal::new(1, 1), Decimal::new(1, 3), 50, 95_000),
            (MOCK_ETH, Decimal::new(1, 2), Decimal::new(1, 2), 50, 3_400),
            (MOCK_SOL, Decimal::new(1, 3), Decimal::new(1, 1), 20, 180),
        ];
        for (id, tick, lot, leverage, mark) in mocks {
            market.add_instrument(
                mock_instrument(id, tick, lot, leverage),
                Some(Decimal::from(mark)),
            );
        }
        market
    }

    /// Registers `meta` (replacing an earlier entry) with an optional
    /// initial `mark`.
    pub fn add_instrument(&self, meta: InstrumentMeta, mark: Option<Decimal>) {
        let instrument_id = meta.instrument_id.clone();
        lock(&self.state)
            .instruments
            .insert(instrument_id.clone(), meta);
        if let Some(mark) = mark {
            self.set_mark(&instrument_id, mark, 1, None);
        }
    }

    /// Sets a quote of `instrument_id` around `mark` rounded to its tick,
    /// with bid and ask `spread_ticks` ticks away; `as_of_ms` pins the
    /// quote time, else it follows the clock. Unknown instruments are
    /// ignored.
    pub fn set_mark(
        &self,
        instrument_id: &str,
        mark: Decimal,
        spread_ticks: u32,
        as_of_ms: Option<i64>,
    ) {
        let now = self.clock.now_ms();
        let mut state = lock(&self.state);
        let Some(meta) = state.instruments.get(instrument_id) else {
            return;
        };
        let tick = meta.tick_for(mark);
        let mark = decimals::round_to_step(mark, tick).unwrap_or(mark);
        let half = tick * Decimal::from(spread_ticks);
        let quote = MarketQuote {
            instrument_id: instrument_id.to_owned(),
            feed_state: state.feed_state,
            as_of_ms: as_of_ms.unwrap_or(now),
            mark: Some(mark),
            last: Some(mark),
            best_bid: Some(mark - half),
            best_ask: Some(mark + half),
        };
        if as_of_ms.is_some() {
            state.pinned.insert(instrument_id.to_owned());
        } else {
            state.pinned.remove(instrument_id);
        }
        state.quotes.insert(instrument_id.to_owned(), quote);
    }

    /// Stores `quote` as given (pinned).
    pub fn set_quote(&self, quote: MarketQuote) {
        let mut state = lock(&self.state);
        state.pinned.insert(quote.instrument_id.clone());
        state.quotes.insert(quote.instrument_id.clone(), quote);
    }

    /// Sets the `sessions` of `calendar`.
    pub fn set_sessions(&self, calendar: &str, mut sessions: Vec<TradingSession>) {
        sessions.sort_by_key(|s| s.open_ms);
        lock(&self.state)
            .calendars
            .insert(calendar.to_owned(), sessions);
    }

    /// Sets (or with `None` clears) the previous `close` of `instrument_id`.
    pub fn set_previous_close(&self, instrument_id: &str, close: Option<Decimal>) {
        let mut state = lock(&self.state);
        match close {
            Some(close) => {
                state.closes.insert(instrument_id.to_owned(), close);
            }
            None => {
                state.closes.remove(instrument_id);
            }
        }
    }

    /// Flags the book of `instrument_id` `stale` (or clears the flag).
    pub fn set_book_stale(&self, instrument_id: &str, stale: bool) {
        let mut state = lock(&self.state);
        if stale {
            state.stale_books.insert(instrument_id.to_owned());
        } else {
            state.stale_books.remove(instrument_id);
        }
    }

    /// Sets the provenance `feed_state` reported on quotes.
    pub fn set_feed_state(&self, feed_state: FeedState) {
        lock(&self.state).feed_state = feed_state;
    }

    /// Makes every call return `None` while `unavailable`.
    pub fn set_unavailable(&self, unavailable: bool) {
        lock(&self.state).unavailable = unavailable;
    }
}

impl MarketData for DemoMarket {
    /// Returns instrument metadata.
    fn instrument(&self, instrument_id: &str) -> PortResult<Option<InstrumentMeta>> {
        let state = lock(&self.state);
        Ok((!state.unavailable)
            .then(|| state.instruments.get(instrument_id).cloned())
            .flatten())
    }

    /// Returns the latest quote; unpinned quotes are observed now.
    fn quote(&self, instrument_id: &str) -> PortResult<Option<MarketQuote>> {
        let now = self.clock.now_ms();
        let state = lock(&self.state);
        if state.unavailable {
            return Ok(None);
        }
        Ok(state.quotes.get(instrument_id).map(|quote| MarketQuote {
            feed_state: state.feed_state,
            as_of_ms: if state.pinned.contains(instrument_id) {
                quote.as_of_ms
            } else {
                now
            },
            ..quote.clone()
        }))
    }

    /// Synthesizes a book around the quote; `None` without a two-sided
    /// quote.
    fn order_book(&self, instrument_id: &str, depth: usize) -> PortResult<Option<BookView>> {
        let Some(quote) = self.quote(instrument_id)? else {
            return Ok(None);
        };
        let state = lock(&self.state);
        let (Some(meta), Some(bid), Some(ask)) = (
            state.instruments.get(instrument_id),
            quote.best_bid,
            quote.best_ask,
        ) else {
            return Ok(None);
        };
        let size = meta.lot_size * Decimal::from(1000);
        let levels = depth.min(20);
        let (bid_tick, ask_tick) = (meta.tick_for(bid), meta.tick_for(ask));
        let step = |i: usize| Decimal::from(u64::try_from(i).unwrap_or(0));
        Ok(Some(BookView {
            instrument_id: instrument_id.to_owned(),
            bids: (0..levels)
                .map(|i| (bid - bid_tick * step(i), size))
                .collect(),
            asks: (0..levels)
                .map(|i| (ask + ask_tick * step(i), size))
                .collect(),
            as_of_ms: quote.as_of_ms,
            stale: state.stale_books.contains(instrument_id),
        }))
    }

    /// Returns configured sessions overlapping the window; empty for
    /// `24x7`, `None` when not configured.
    fn sessions(
        &self,
        calendar: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> PortResult<Option<Vec<TradingSession>>> {
        let state = lock(&self.state);
        if state.unavailable {
            return Ok(None);
        }
        if calendar == CONTINUOUS_CALENDAR {
            return Ok(Some(Vec::new()));
        }
        Ok(state.calendars.get(calendar).map(|sessions| {
            sessions
                .iter()
                .filter(|s| s.close_ms > start_ms && s.open_ms < end_ms)
                .cloned()
                .collect()
        }))
    }

    /// Returns the configured previous close.
    fn previous_close(&self, instrument_id: &str) -> PortResult<Option<Decimal>> {
        let state = lock(&self.state);
        Ok((!state.unavailable)
            .then(|| state.closes.get(instrument_id).copied())
            .flatten())
    }
}
