// SPDX-License-Identifier: MIT
//! Paper trading venue simulator (PAPER mode).
//!
//! Port of Python `adapters/paper.py`: resting orders, triggers,
//! reduce-only enforcement, book-walk slippage and maker/taker fees, with
//! fault injection for chaos tests (ACK loss, timeouts, rejects, duplicate
//! and out-of-order events, dropped fill events, cancel-versus-fill races).
//! Exchange-listed securities fill only in session, round to the tick
//! ladder inside the daily limits, are long-only cash in shares, pay Taiwan
//! fees and tax, and settle T+n as unsettled cash. No real order is sent.
//!
//! Durability: the simulator works in memory, and the OMS records what it
//! needs to rebuild it ([`TradingAdapter::simulated_order`],
//! [`TradingAdapter::simulated_settlement`]) in the transaction that
//! applies each venue change. At start [`PaperVenue::restore`] reloads the
//! working orders, positions, cash and pending settlements from the
//! database (see `oms::simulators`); a cancel that was pending completes.
//!
//! Market reads: one tick reads each instrument's quote and order book at
//! most once, and resting orders reuse a quote younger than the
//! [`QuoteCache`] interval (shared by the simulators that share the
//! cache), so the venue load grows with the instruments traded, not with
//! the open orders. Submissions always read fresh prices.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rust_decimal::Decimal;

use crate::decimals::{self, BPS};
use crate::domain::accounts::{TradingCapabilities, paper_currency};
use crate::domain::equities;
use crate::domain::market::{BookView, InstrumentMeta, MarketQuote};
use crate::domain::simulation::{OrderRecord, Settlement, ledger_amount};
use crate::enums::{
    HealthState, OrderSide, OrderState, OrderType, PriceBasis, TimeInForce, TradingStatus,
};
use crate::error::{ErrorCode, ExecutionError};
use crate::memory::lock;
use crate::ports::{
    Clock, MarketData, PortResult, SimulatorSnapshot, SimulatorView, TradingAdapter,
    VenueAccountSnapshot, VenueEvent, VenueFill, VenueOrderRequest, VenueOrderState, VenuePosition,
    VenueSubmitResult,
};

/// One UTC day in milliseconds.
const DAY_MS: i64 = 86_400_000;
/// Calendar window fetched before now.
const SESSION_BACK_MS: i64 = 5 * DAY_MS;
/// Calendar window fetched after now (reaches T+n across holidays).
const SESSION_AHEAD_MS: i64 = 15 * DAY_MS;

/// Fault injection switches (counters decrement when consumed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultPlan {
    /// Submits to accept and then answer with a timeout (ACK lost).
    pub drop_ack_next: u32,
    /// Submits to answer with a timeout without accepting them.
    pub timeout_before_next: u32,
    /// Submits to reject.
    pub reject_next: u32,
    /// Refuse submits and report UNAVAILABLE health.
    pub unavailable: bool,
    /// Emit every stream event twice.
    pub duplicate_events: bool,
    /// Emit each event batch in reverse order.
    pub reverse_events: bool,
    /// Do not emit fill events (status only).
    pub drop_fill_events: bool,
    /// Cancels that lose the race: the order fills first.
    pub fill_before_cancel_next: u32,
    /// Cancels to process and then answer with a timeout.
    pub cancel_timeout_next: u32,
    /// Whether the venue supports client-id queries.
    pub query_by_client_id: bool,
    /// Client-id queries to answer with a timeout.
    pub query_fails_next: u32,
    /// Fraction of the remainder a resting order fills per tick.
    pub partial_fill_fraction: Option<Decimal>,
}

impl Default for FaultPlan {
    /// Returns a plan without faults.
    fn default() -> Self {
        Self {
            drop_ack_next: 0,
            timeout_before_next: 0,
            reject_next: 0,
            unavailable: false,
            duplicate_events: false,
            reverse_events: false,
            drop_fill_events: false,
            fill_before_cancel_next: 0,
            cancel_timeout_next: 0,
            query_by_client_id: true,
            query_fails_next: 0,
            partial_fill_fraction: None,
        }
    }
}

/// Reads of one quote cache.
#[derive(Debug, Default)]
struct QuoteState {
    /// Current tick number.
    tick: u64,
    /// Latest quote by instrument: tick read in, read time, quote.
    quotes: HashMap<String, (u64, i64, Option<MarketQuote>)>,
    /// Book read in the current tick by instrument.
    books: HashMap<String, Option<BookView>>,
}

/// Quotes and books one or more simulators read while ticking (Python
/// `QuoteCache`): within one tick ([`QuoteCache::begin_tick`]) each
/// instrument is read at most once; across ticks a quote younger than the
/// interval is reused.
pub struct QuoteCache {
    /// Market gateway.
    market: Arc<dyn MarketData>,
    /// Time source.
    clock: Arc<dyn Clock>,
    /// How long a resting order may reuse a quote (0: one per tick).
    interval_ms: i64,
    /// Reads so far.
    state: Mutex<QuoteState>,
}

impl std::fmt::Debug for QuoteCache {
    /// Writes the interval.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QuoteCache")
            .field("interval_ms", &self.interval_ms)
            .finish_non_exhaustive()
    }
}

impl QuoteCache {
    /// Returns a cache reading `market` at `clock` that lets resting orders
    /// reuse a quote for `interval_ms` (0 reads one per tick).
    pub fn new(market: Arc<dyn MarketData>, clock: Arc<dyn Clock>, interval_ms: i64) -> Self {
        Self {
            market,
            clock,
            interval_ms,
            state: Mutex::new(QuoteState::default()),
        }
    }

    /// Starts a tick: later reads may not reuse an older tick's book.
    pub fn begin_tick(&self) {
        let mut state = lock(&self.state);
        state.tick += 1;
        state.books.clear();
    }

    /// Returns the quote of `instrument_id` (failures map to `None`),
    /// reading the market when `fresh` (submission) or when no recent
    /// quote is cached.
    pub fn quote(&self, instrument_id: &str, fresh: bool) -> Option<MarketQuote> {
        let now = self.clock.now_ms();
        let tick = {
            let state = lock(&self.state);
            if !fresh
                && let Some((read_tick, read_ms, quote)) = state.quotes.get(instrument_id)
                && (*read_tick == state.tick
                    || (self.interval_ms > 0 && now - read_ms < self.interval_ms))
            {
                return quote.clone();
            }
            state.tick
        };
        let quote = self.market.quote(instrument_id).ok().flatten();
        lock(&self.state)
            .quotes
            .insert(instrument_id.to_owned(), (tick, now, quote.clone()));
        quote
    }

    /// Returns the 50-level book of `instrument_id` (failures map to
    /// `None`), reading the market when `fresh` or not yet read this tick.
    pub fn order_book(&self, instrument_id: &str, fresh: bool) -> Option<BookView> {
        if !fresh && let Some(book) = lock(&self.state).books.get(instrument_id) {
            return book.clone();
        }
        let book = self.market.order_book(instrument_id, 50).ok().flatten();
        lock(&self.state)
            .books
            .insert(instrument_id.to_owned(), book.clone());
        book
    }
}

/// Order resting in the simulator.
#[derive(Debug, Clone)]
struct SimOrder {
    /// Venue request (replaced by amendments).
    request: VenueOrderRequest,
    /// Simulated venue id.
    exchange_order_id: String,
    /// Current status.
    status: OrderState,
    /// Cumulative filled quantity.
    filled: Decimal,
    /// Whether a stop order triggered.
    triggered: bool,
    /// Status reason.
    reason: Option<String>,
    /// Last update.
    ts_ms: i64,
    /// Acceptance time.
    accepted_ms: i64,
    /// Close at which a DAY order expires, once known.
    expires_at_ms: Option<i64>,
}

impl SimOrder {
    /// Returns the venue view of the order.
    fn state(&self) -> VenueOrderState {
        VenueOrderState {
            client_order_id: self.request.client_order_id.clone(),
            exchange_order_id: Some(self.exchange_order_id.clone()),
            status: self.status,
            filled_base: self.filled,
            reason: self.reason.clone(),
            ts_ms: self.ts_ms,
        }
    }

    /// Whether the order can still fill.
    fn open(&self) -> bool {
        matches!(
            self.status,
            OrderState::Acknowledged | OrderState::PartiallyFilled
        )
    }
}

/// A securities cash flow awaiting settlement.
#[derive(Debug, Clone, Copy)]
struct Pending {
    /// Settlement time.
    settles_at_ms: i64,
    /// Cash flow net of fees (negative = payable).
    amount: Decimal,
}

/// Per-account simulator state.
#[derive(Debug, Clone, Default)]
struct SimAccount {
    /// Orders in insertion order.
    orders: Vec<SimOrder>,
    /// Signed quantity and entry price per instrument.
    positions: BTreeMap<String, (Decimal, Option<Decimal>)>,
    /// Fills in time order.
    fills: Vec<VenueFill>,
    /// Undelivered stream events.
    events: Vec<VenueEvent>,
    /// Realized PnL net of fees.
    realized: Decimal,
    /// Settled cash change since the start.
    cash_delta: Decimal,
    /// Securities cash flows awaiting settlement.
    pending: Vec<Pending>,
    /// Extra holdings appended to `list_positions` (test hook).
    extra_positions: Vec<VenuePosition>,
    /// Settlement of each securities fill by fill id.
    settlements: HashMap<String, Settlement>,
}

impl SimAccount {
    /// Returns the index of the order with `client_order_id`.
    fn index(&self, client_order_id: &str) -> Option<usize> {
        self.orders
            .iter()
            .position(|o| o.request.client_order_id == client_order_id)
    }
}

/// Mutable simulator state behind one lock.
#[derive(Debug, Default)]
struct Inner {
    /// Accounts in creation order.
    accounts: Vec<(String, SimAccount)>,
    /// Order and stream sequence.
    seq: u64,
    /// Fill sequence.
    fill_seq: u64,
    /// Number of the last fill restored from the database.
    restored_fill_seq: u64,
    /// Fault plan.
    faults: FaultPlan,
}

impl Inner {
    /// Returns the state of `account_id`, creating it if new.
    fn acct(&mut self, account_id: &str) -> &mut SimAccount {
        let index = match self.accounts.iter().position(|(id, _)| id == account_id) {
            Some(index) => index,
            None => {
                self.accounts
                    .push((account_id.to_owned(), SimAccount::default()));
                self.accounts.len() - 1
            }
        };
        &mut self.accounts[index].1
    }

    /// Returns the next stream sequence number.
    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Buffers an event carrying the state of order `index` of
    /// `account_id`.
    fn emit_order(&mut self, account_id: &str, index: usize) {
        let sequence = self.next_seq();
        let acct = self.acct(account_id);
        let state = acct.orders[index].state();
        acct.events.push(order_event(account_id, sequence, state));
    }
}

/// Builds an order event of `account_id` numbered `sequence`.
fn order_event(account_id: &str, sequence: u64, state: VenueOrderState) -> VenueEvent {
    VenueEvent {
        account_id: account_id.to_owned(),
        sequence,
        order: Some(state),
        fill: None,
        position: None,
        balance: None,
        resync: false,
    }
}

/// Returns the currency the simulator keeps `account_id` in: the currency
/// a paper account id encodes, else USD.
fn sim_currency(account_id: &str) -> String {
    paper_currency(account_id).unwrap_or_else(|| "USD".to_owned())
}

/// Securities fee and settlement details of a fill.
#[derive(Debug, Clone)]
struct FillTerms {
    /// Fee override, else maker/taker rates.
    fee: Option<Decimal>,
    /// Fee currency.
    fee_asset: String,
    /// Settlement time of a securities cash flow; `None` settles at once.
    settles_at_ms: Option<i64>,
}

impl Default for FillTerms {
    /// Returns crypto terms: rate fees in USD, immediate settlement.
    fn default() -> Self {
        Self {
            fee: None,
            fee_asset: "USD".to_owned(),
            settles_at_ms: None,
        }
    }
}

/// In-memory simulated venue implementing [`TradingAdapter`].
pub struct PaperVenue {
    /// Market gateway for prices and books.
    market: Arc<dyn MarketData>,
    /// Time source.
    clock: Arc<dyn Clock>,
    /// Adapter name, used in ids and notes.
    name: String,
    /// Maker fee in basis points.
    maker_bps: Decimal,
    /// Taker fee in basis points.
    taker_bps: Decimal,
    /// Equity reported for USD accounts.
    starting_equity: Decimal,
    /// Starting cash by currency of non-USD paper accounts.
    starting_cash: HashMap<String, Decimal>,
    /// Quote cache (shared with the other simulator when wired so).
    quotes: Arc<QuoteCache>,
    /// Simulator state.
    inner: Mutex<Inner>,
    /// Submit calls received (for tests).
    submit_calls: AtomicU64,
}

impl std::fmt::Debug for PaperVenue {
    /// Writes the simulator name.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PaperVenue")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl PaperVenue {
    /// Returns a simulator named `name` pricing from `market` at `clock`,
    /// with 2/5 bps maker/taker fees and 100,000 starting equity.
    pub fn new(market: Arc<dyn MarketData>, clock: Arc<dyn Clock>, name: &str) -> Self {
        let quotes = Arc::new(QuoteCache::new(Arc::clone(&market), Arc::clone(&clock), 0));
        Self {
            market,
            clock,
            quotes,
            name: name.to_owned(),
            maker_bps: Decimal::from(2),
            taker_bps: Decimal::from(5),
            starting_equity: Decimal::from(100_000),
            starting_cash: HashMap::new(),
            inner: Mutex::new(Inner::default()),
            submit_calls: AtomicU64::new(0),
        }
    }

    /// Returns the simulator with `maker_bps`/`taker_bps` fees.
    #[must_use]
    pub fn with_fees(mut self, maker_bps: Decimal, taker_bps: Decimal) -> Self {
        self.maker_bps = maker_bps;
        self.taker_bps = taker_bps;
        self
    }

    /// Returns the simulator with `starting_equity` for USD accounts and
    /// `starting_cash` by currency for the others.
    #[must_use]
    pub fn with_equity(
        mut self,
        starting_equity: Decimal,
        starting_cash: HashMap<String, Decimal>,
    ) -> Self {
        self.starting_equity = starting_equity;
        self.starting_cash = starting_cash;
        self
    }

    /// Returns the simulator reading its quotes through `quotes` (shared
    /// with another simulator, or with a reuse interval).
    #[must_use]
    pub fn with_quotes(mut self, quotes: Arc<QuoteCache>) -> Self {
        self.quotes = quotes;
        self
    }

    /// Returns the simulator name, the prefix of its order and fill ids.
    pub fn simulator_name(&self) -> &str {
        &self.name
    }

    /// Rebuilds the simulator from `snapshot`, read from the database at
    /// start (Python `restore`).
    ///
    /// Positions and their entry prices come back as stored; equity is the
    /// starting cash plus the realized PnL of every stored fill; settled
    /// cash adds the fills that settled at once and the securities flows
    /// whose settlement time has passed, the others stay pending. Working
    /// orders rest again with their fill, acceptance time and trigger; an
    /// order whose cancel was pending is canceled and reported, so the OMS
    /// completes the cancel. Order and fill ids continue after the stored
    /// ones.
    pub fn restore(&self, snapshot: SimulatorSnapshot) {
        let now = self.clock.now_ms();
        let mut inner = lock(&self.inner);
        for (account_id, position) in snapshot.positions {
            inner.acct(&account_id).positions.insert(
                position.instrument_id,
                (position.signed_qty, position.entry_price),
            );
        }
        for fill in snapshot.fills {
            let acct = inner.acct(&fill.account_id);
            let realized = ledger_amount(fill.realized_pnl);
            acct.realized += realized;
            match fill.settlement {
                None => acct.cash_delta += realized,
                Some(settlement) => {
                    acct.pending.push(Pending {
                        settles_at_ms: settlement.settles_at_ms,
                        amount: settlement.amount,
                    });
                    acct.settlements.insert(fill.exchange_fill_id, settlement);
                }
            }
        }
        inner.seq = inner.seq.max(snapshot.last_order_seq);
        inner.fill_seq = inner.fill_seq.max(snapshot.last_fill_seq);
        inner.restored_fill_seq = inner.fill_seq;
        for restored in snapshot.orders {
            let request = restored.request;
            let account_id = request.account_id.clone();
            let record = restored.record.unwrap_or(OrderRecord {
                accepted_ms: restored.created_at_ms,
                triggered: false,
            });
            let order = SimOrder {
                exchange_order_id: restored
                    .exchange_order_id
                    .unwrap_or_else(|| format!("{}-{}", self.name, request.client_order_id)),
                status: if restored.filled_base > Decimal::ZERO {
                    OrderState::PartiallyFilled
                } else {
                    OrderState::Acknowledged
                },
                filled: restored.filled_base,
                triggered: record.triggered,
                reason: None,
                ts_ms: restored.updated_at_ms,
                accepted_ms: record.accepted_ms,
                expires_at_ms: None,
                request,
            };
            let acct = inner.acct(&account_id);
            let index = match acct.index(&order.request.client_order_id) {
                Some(index) => {
                    acct.orders[index] = order;
                    index
                }
                None => {
                    acct.orders.push(order);
                    acct.orders.len() - 1
                }
            };
            if restored.cancel_pending {
                let order = &mut inner.acct(&account_id).orders[index];
                order.status = OrderState::Canceled;
                order.reason = Some("canceled by user".to_owned());
                order.ts_ms = now;
                inner.emit_order(&account_id, index);
            }
        }
    }

    /// Runs `edit` on the fault plan and returns its result.
    pub fn faults<R>(&self, edit: impl FnOnce(&mut FaultPlan) -> R) -> R {
        edit(&mut lock(&self.inner).faults)
    }

    /// Returns the number of submit calls received.
    pub fn submit_calls(&self) -> u64 {
        self.submit_calls.load(Ordering::SeqCst)
    }

    /// Returns and clears the buffered events of `account_id`, with the
    /// stream faults applied.
    pub fn drain_events(&self, account_id: &str) -> Vec<VenueEvent> {
        let mut inner = lock(&self.inner);
        let faults = inner.faults.clone();
        let mut events = std::mem::take(&mut inner.acct(account_id).events);
        if faults.drop_fill_events {
            events.retain(|e| e.fill.is_none());
        }
        if faults.duplicate_events {
            events = events.into_iter().flat_map(|e| [e.clone(), e]).collect();
        }
        if faults.reverse_events {
            events.reverse();
        }
        events
    }

    /// Lists accounts that have open orders.
    pub fn accounts_with_open_orders(&self) -> Vec<String> {
        lock(&self.inner)
            .accounts
            .iter()
            .filter(|(_, a)| a.orders.iter().any(SimOrder::open))
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Lists accounts known to the simulator.
    pub fn account_ids(&self) -> Vec<String> {
        lock(&self.inner)
            .accounts
            .iter()
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Returns the simulated signed quantity and entry price of
    /// `instrument_id` on `account_id`.
    pub fn position(
        &self,
        account_id: &str,
        instrument_id: &str,
    ) -> Option<(Decimal, Option<Decimal>)> {
        lock(&self.inner)
            .acct(account_id)
            .positions
            .get(instrument_id)
            .copied()
    }

    /// Overwrites the simulated position of `instrument_id` on `account_id`
    /// with `signed_qty` at `entry_price` (chaos hook: venue drift).
    pub fn set_position(
        &self,
        account_id: &str,
        instrument_id: &str,
        signed_qty: Decimal,
        entry_price: Option<Decimal>,
    ) {
        lock(&self.inner)
            .acct(account_id)
            .positions
            .insert(instrument_id.to_owned(), (signed_qty, entry_price));
    }

    /// Sets holdings appended to the positions listed for `account_id`
    /// (test hook: e.g. unmanaged broker holdings).
    pub fn set_extra_positions(&self, account_id: &str, extra: Vec<VenuePosition>) {
        lock(&self.inner).acct(account_id).extra_positions = extra;
    }

    /// Evaluates every open order against current quotes; returns the
    /// number of fills produced.
    pub fn tick(&self) -> usize {
        let mut produced = 0;
        self.quotes.begin_tick();
        for account_id in self.accounts_with_open_orders() {
            let mut inner = lock(&self.inner);
            let count = inner.acct(&account_id).orders.len();
            for index in 0..count {
                if inner.acct(&account_id).orders[index].open() {
                    produced += self.process(&mut inner, &account_id, index, false).len();
                }
            }
        }
        produced
    }

    /// Fetches a quote, mapping failures to `None`; a tick (`fresh`
    /// false) may reuse a recent one.
    fn quote(&self, instrument_id: &str, fresh: bool) -> Option<MarketQuote> {
        self.quotes.quote(instrument_id, fresh)
    }

    /// Fetches instrument metadata, mapping failures to `None`.
    fn instrument(&self, instrument_id: &str) -> Option<InstrumentMeta> {
        self.market.instrument(instrument_id).ok().flatten()
    }

    /// Fetches sessions around now for the calendar of `meta`.
    fn sessions(
        &self,
        meta: Option<&InstrumentMeta>,
    ) -> Option<Vec<crate::domain::market::TradingSession>> {
        let meta = meta?;
        let now = self.clock.now_ms();
        self.market
            .sessions(
                &meta.calendar,
                now - SESSION_BACK_MS,
                now + SESSION_AHEAD_MS,
            )
            .ok()
            .flatten()
    }

    /// Matches order `index` of `account_id` against the market; `initial`
    /// on submission. Returns the fills produced.
    ///
    /// In order: session rules (securities), the quote, the reduce-only or
    /// long-only cap, the stop trigger, then the market or limit match.
    fn process(
        &self,
        inner: &mut Inner,
        account_id: &str,
        index: usize,
        initial: bool,
    ) -> Vec<VenueFill> {
        let req = inner.acct(account_id).orders[index].request.clone();
        let security = equities::is_security(&req.instrument_id);
        let mut meta = None;
        if security {
            meta = self.instrument(&req.instrument_id);
            if !self.in_session(inner, account_id, index, meta.as_ref(), initial) {
                return Vec::new();
            }
        }
        let Some(quote) = self.quote(&req.instrument_id, initial) else {
            if initial {
                inner.emit_order(account_id, index);
            }
            return Vec::new();
        };
        let mut produced = Vec::new();
        let mut triggered_now = false;
        let filled = inner.acct(account_id).orders[index].filled;
        let mut remaining = req.quantity_base - filled;
        let cap = Self::reduce_cap(inner.acct(account_id), &req);
        if let Some(cap) = cap {
            if cap <= Decimal::ZERO {
                let order = &mut inner.acct(account_id).orders[index];
                order.status = OrderState::Canceled;
                order.reason = Some(if security && !req.reduce_only {
                    "long-only account holds no shares to sell".to_owned()
                } else {
                    "reduce-only order would increase the position".to_owned()
                });
                inner.emit_order(account_id, index);
                return Vec::new();
            }
            remaining = remaining.min(cap);
        }
        let kind = req.order_type;
        let triggered = inner.acct(account_id).orders[index].triggered;
        if matches!(kind, OrderType::StopMarket | OrderType::StopLimit) && !triggered {
            let basis = if matches!(req.trigger_basis, None | Some(PriceBasis::Mark)) {
                quote.mark
            } else {
                quote.last
            };
            let price = basis
                .filter(|p| !p.is_zero())
                .or_else(|| quote.reference_price());
            let hit = match (price, req.trigger_price) {
                (Some(price), Some(trigger)) => match req.side {
                    OrderSide::Buy => price >= trigger,
                    OrderSide::Sell => price <= trigger,
                },
                _ => false,
            };
            if !hit {
                if initial {
                    inner.emit_order(account_id, index);
                }
                return Vec::new();
            }
            inner.acct(account_id).orders[index].triggered = true;
            // A trigger is reported (and so recorded durably) even when
            // the order does not fill yet.
            triggered_now = true;
        }
        let triggered = inner.acct(account_id).orders[index].triggered;
        if kind == OrderType::Market || (kind == OrderType::StopMarket && triggered) {
            let mut price = self.walk_price(&req, remaining, &quote, initial);
            if let (Some(raw), Some(meta)) = (price, meta.as_ref()) {
                price = Some(self.exchange_price(meta, raw));
            }
            match price {
                None => {
                    let order = &mut inner.acct(account_id).orders[index];
                    order.status = OrderState::Canceled;
                    order.reason = Some("no liquidity for market order".to_owned());
                }
                Some(price) => {
                    produced.push(self.book(
                        inner,
                        account_id,
                        index,
                        remaining,
                        price,
                        false,
                        meta.as_ref(),
                    ));
                }
            }
            let order = &mut inner.acct(account_id).orders[index];
            if order.open() && matches!(req.time_in_force, TimeInForce::Ioc | TimeInForce::Fok) {
                order.status = OrderState::Canceled;
                order.reason = Some("IOC remainder canceled".to_owned());
            }
        } else if let Some(limit) = req.limit_price {
            let best = match req.side {
                OrderSide::Buy => quote.best_ask,
                OrderSide::Sell => quote.best_bid,
            };
            let crosses = best.is_some_and(|best| match req.side {
                OrderSide::Buy => best <= limit,
                OrderSide::Sell => best >= limit,
            });
            if crosses && initial && req.time_in_force == TimeInForce::PostOnly {
                let order = &mut inner.acct(account_id).orders[index];
                order.status = OrderState::Rejected;
                order.reason = Some("post-only order would take liquidity".to_owned());
            } else if let (true, Some(best)) = (crosses, best) {
                let fraction = inner.faults.partial_fill_fraction.filter(|f| !f.is_zero());
                let qty = match fraction {
                    Some(fraction) if !initial => {
                        self.partial(&req.instrument_id, remaining, fraction)
                    }
                    _ => remaining,
                };
                let fill_price = if initial { best } else { limit };
                produced.push(self.book(
                    inner,
                    account_id,
                    index,
                    qty,
                    fill_price,
                    !initial,
                    meta.as_ref(),
                ));
            } else if matches!(req.time_in_force, TimeInForce::Ioc | TimeInForce::Fok) {
                let order = &mut inner.acct(account_id).orders[index];
                order.status = OrderState::Canceled;
                order.reason = Some("IOC limit did not cross".to_owned());
            }
        }
        let now = self.clock.now_ms();
        let order = &mut inner.acct(account_id).orders[index];
        order.ts_ms = now;
        let open = order.open();
        if initial || !produced.is_empty() || triggered_now || !open {
            inner.emit_order(account_id, index);
        }
        produced
    }

    /// Computes a partial fill of `fraction` of `remaining` on
    /// `instrument_id`, floored to the lot (all of it when that is zero).
    fn partial(&self, instrument_id: &str, remaining: Decimal, fraction: Decimal) -> Decimal {
        let mut qty = remaining * fraction;
        if let Some(meta) = self.instrument(instrument_id) {
            let mut step = meta.lot_size;
            if let Some(board) = meta.board_lot
                && decimals::is_multiple(remaining, board)
            {
                step = board;
            }
            qty = decimals::floor_to_step(qty, step).unwrap_or(qty);
        }
        if qty > Decimal::ZERO { qty } else { remaining }
    }

    /// Returns the maximum fill of `req` in `acct`: reduce-only orders and
    /// long-only securities sells are capped by the position; `None` when
    /// uncapped.
    fn reduce_cap(acct: &SimAccount, req: &VenueOrderRequest) -> Option<Decimal> {
        let long_only = equities::is_security(&req.instrument_id) && req.side == OrderSide::Sell;
        if !req.reduce_only && !long_only {
            return None;
        }
        let qty = acct
            .positions
            .get(&req.instrument_id)
            .map_or(Decimal::ZERO, |(q, _)| *q);
        Some(match req.side {
            OrderSide::Sell => qty.max(Decimal::ZERO),
            OrderSide::Buy => (-qty).max(Decimal::ZERO),
        })
    }

    /// Prices a taker fill of `quantity` for `req` by walking the book
    /// (read again when `fresh`, on submission), falling back to the best
    /// opposite price, then the reference price of `quote`.
    fn walk_price(
        &self,
        req: &VenueOrderRequest,
        quantity: Decimal,
        quote: &MarketQuote,
        fresh: bool,
    ) -> Option<Decimal> {
        if let Some(book) = self.quotes.order_book(&req.instrument_id, fresh)
            && !book.stale
            && let Some(price) = book.walk(req.side, quantity)
        {
            return Some(price);
        }
        let best = match req.side {
            OrderSide::Buy => quote.best_ask,
            OrderSide::Sell => quote.best_bid,
        };
        best.filter(|p| !p.is_zero())
            .or_else(|| quote.reference_price())
    }

    /// Applies session rules to securities order `index` of `account_id`
    /// with `meta` before matching (`initial` on submission); returns true
    /// when the exchange is open and matching may proceed.
    fn in_session(
        &self,
        inner: &mut Inner,
        account_id: &str,
        index: usize,
        meta: Option<&InstrumentMeta>,
        initial: bool,
    ) -> bool {
        let now = self.clock.now_ms();
        let sessions = self.sessions(meta);
        let order = &mut inner.acct(account_id).orders[index];
        if let Some(sessions) = &sessions
            && order.expires_at_ms.is_none()
            && order.request.time_in_force == TimeInForce::Day
        {
            order.expires_at_ms = equities::day_order_expiry(sessions, order.accepted_ms);
        }
        if order.expires_at_ms.is_some_and(|expiry| now >= expiry) {
            order.status = OrderState::Expired;
            order.reason = Some("DAY order expired at the close".to_owned());
        } else if sessions
            .as_ref()
            .is_none_or(|s| !equities::session_state(s, now).open)
        {
            if matches!(
                order.request.time_in_force,
                TimeInForce::Ioc | TimeInForce::Fok
            ) {
                order.status = OrderState::Canceled;
                order.reason = Some("exchange closed; IOC/FOK canceled".to_owned());
            } else if !initial {
                return false;
            }
        } else {
            return true;
        }
        order.ts_ms = now;
        inner.emit_order(account_id, index);
        false
    }

    /// Puts a simulated market fill `price` on the tick grid of `meta`
    /// inside the daily limits.
    fn exchange_price(&self, meta: &InstrumentMeta, price: Decimal) -> Decimal {
        let price = equities::round_to_tick(price, meta).unwrap_or(price);
        if meta.price_limit_pct.is_none() {
            return price;
        }
        let reference = self
            .market
            .previous_close(&meta.instrument_id)
            .ok()
            .flatten();
        reference
            .and_then(|r| equities::price_limits(r, meta))
            .map_or(price, |limits| limits.clamp(price))
    }

    /// Books a fill of `quantity` at `price` (`maker` or taker) for order
    /// `index` of `account_id`, with securities fees and settlement when
    /// `meta` is a security's.
    #[allow(clippy::too_many_arguments)]
    fn book(
        &self,
        inner: &mut Inner,
        account_id: &str,
        index: usize,
        quantity: Decimal,
        price: Decimal,
        maker: bool,
        meta: Option<&InstrumentMeta>,
    ) -> VenueFill {
        let req = inner.acct(account_id).orders[index].request.clone();
        let Some(meta) = meta.filter(|_| equities::is_security(&req.instrument_id)) else {
            return self.fill(
                inner,
                account_id,
                index,
                quantity,
                price,
                maker,
                FillTerms::default(),
            );
        };
        let venue = equities::parse_instrument_id(&req.instrument_id).venue;
        let now = self.clock.now_ms();
        let fee = equities::is_taiwan(&venue).then(|| {
            equities::taiwan_fee(
                req.side,
                quantity * price,
                equities::taiwan_tax_class(&req.instrument_id, Some(meta.asset_class)),
                now,
                false,
            )
        });
        let days = equities::lookup(equities::SETTLEMENT_DAYS, &meta.calendar).unwrap_or(2);
        let settles = self
            .sessions(Some(meta))
            .and_then(|sessions| equities::settlement_ms(&sessions, now, days))
            .unwrap_or_else(|| equities::fallback_settlement_ms(now, days));
        let terms = FillTerms {
            fee,
            fee_asset: equities::instrument_currency(&req.instrument_id, Some(&meta.quote)),
            settles_at_ms: Some(settles),
        };
        self.fill(inner, account_id, index, quantity, price, maker, terms)
    }

    /// Books a fill of `quantity` at `price` for order `index` of
    /// `account_id` under `terms` and updates the simulated position.
    #[allow(clippy::too_many_arguments)]
    fn fill(
        &self,
        inner: &mut Inner,
        account_id: &str,
        index: usize,
        quantity: Decimal,
        price: Decimal,
        maker: bool,
        terms: FillTerms,
    ) -> VenueFill {
        inner.fill_seq += 1;
        let fill_seq = inner.fill_seq;
        let rate = if maker {
            self.maker_bps
        } else {
            self.taker_bps
        };
        let fee = terms.fee.unwrap_or_else(|| quantity * price * rate / BPS);
        let now = self.clock.now_ms();
        let sequence = inner.next_seq();
        let acct = inner.acct(account_id);
        // PnL realized by this fill net of its fee, computed like the OMS
        // position (`Position::apply_fill`).
        let mut fill_realized = -fee;
        let order = &mut acct.orders[index];
        let req = order.request.clone();
        let fill = VenueFill {
            exchange_fill_id: format!("{}-fill-{fill_seq}", self.name),
            client_order_id: req.client_order_id.clone(),
            price,
            quantity_base: quantity,
            fee,
            fee_asset: terms.fee_asset.clone(),
            liquidity: if maker { "maker" } else { "taker" }.to_owned(),
            ts_ms: now,
        };
        order.filled += quantity;
        order.status = if order.filled >= req.quantity_base {
            OrderState::Filled
        } else {
            OrderState::PartiallyFilled
        };
        let (qty, entry) = acct
            .positions
            .get(&req.instrument_id)
            .copied()
            .unwrap_or((Decimal::ZERO, None));
        let delta = if req.side == OrderSide::Buy {
            quantity
        } else {
            -quantity
        };
        if qty.is_zero() || (qty > Decimal::ZERO) == (delta > Decimal::ZERO) {
            let cost = decimals::py_add(
                decimals::py_mul(entry.unwrap_or(Decimal::ZERO), qty.abs()),
                decimals::py_mul(price, quantity),
            );
            let new_qty = qty + delta;
            acct.positions.insert(
                req.instrument_id.clone(),
                (new_qty, Some(decimals::py_div(cost, new_qty.abs()))),
            );
        } else {
            let closing = qty.abs().min(quantity);
            let direction = if qty > Decimal::ZERO {
                Decimal::ONE
            } else {
                Decimal::NEGATIVE_ONE
            };
            fill_realized += (price - entry.unwrap_or(price)) * closing * direction;
            let new_qty = qty + delta;
            let new_entry = if new_qty.is_zero() {
                None
            } else if delta.abs() <= qty.abs() {
                entry
            } else {
                Some(price)
            };
            acct.positions
                .insert(req.instrument_id.clone(), (new_qty, new_entry));
        }
        // The ledger adds each fill's amounts at a fixed scale, exactly and
        // in any order, so a simulator restored from the stored fills (by
        // either service) reports the same cash, byte for byte.
        let realized = ledger_amount(fill_realized);
        acct.realized += realized;
        match terms.settles_at_ms {
            None => acct.cash_delta += realized,
            Some(settles_at_ms) => {
                let gross = quantity * price;
                let flow = if req.side == OrderSide::Buy {
                    -gross
                } else {
                    gross
                };
                let settlement = Settlement {
                    amount: ledger_amount(flow - fee),
                    settles_at_ms,
                };
                acct.pending.push(Pending {
                    settles_at_ms,
                    amount: settlement.amount,
                });
                acct.settlements
                    .insert(fill.exchange_fill_id.clone(), settlement);
            }
        }
        acct.fills.push(fill.clone());
        acct.events.push(VenueEvent {
            account_id: account_id.to_owned(),
            sequence,
            order: None,
            fill: Some(fill.clone()),
            position: None,
            balance: None,
            resync: false,
        });
        fill
    }
}

impl TradingAdapter for PaperVenue {
    /// Returns the adapter name.
    fn name(&self) -> String {
        self.name.clone()
    }

    /// Returns simulator capabilities: AVAILABLE, every order type, native
    /// protection, a long-only cash account in the account's currency.
    fn capabilities(&self, account_id: &str) -> PortResult<TradingCapabilities> {
        let currency = sim_currency(account_id);
        let venues = equities::EXCHANGE_CURRENCY
            .iter()
            .filter(|(_, ccy)| *ccy == currency)
            .map(|(venue, _)| (*venue).to_owned())
            .collect();
        let mut caps = TradingCapabilities::full("mock", TradingStatus::Available);
        caps.query_by_client_id = lock(&self.inner).faults.query_by_client_id;
        let mut label = self.name.clone();
        if let Some(first) = label.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        caps.notes = vec![format!(
            "{label} simulator: no real orders are sent; fills are simulated from market data."
        )];
        caps.tradable_venues = venues;
        caps.cash_account = true;
        caps.odd_lot = true;
        caps.queue_market_when_closed = true;
        caps.simulation = true;
        caps.currencies = vec![currency];
        Ok(caps)
    }

    /// Returns UNAVAILABLE while the simulator is faulted down.
    fn health(&self) -> PortResult<HealthState> {
        Ok(if lock(&self.inner).faults.unavailable {
            HealthState::Unavailable
        } else {
            HealthState::Healthy
        })
    }

    /// Returns simulated balances, settling cash flows that are due.
    fn account_snapshot(&self, account_id: &str) -> PortResult<VenueAccountSnapshot> {
        let now = self.clock.now_ms();
        let currency = sim_currency(account_id);
        let starting = self
            .starting_cash
            .get(&currency)
            .copied()
            .unwrap_or(self.starting_equity);
        let mut inner = lock(&self.inner);
        let acct = inner.acct(account_id);
        let due: Decimal = acct
            .pending
            .iter()
            .filter(|p| p.settles_at_ms <= now)
            .map(|p| p.amount)
            .sum();
        acct.pending.retain(|p| p.settles_at_ms > now);
        acct.cash_delta += due;
        let equity = starting + acct.realized;
        Ok(VenueAccountSnapshot {
            equity,
            available_margin: equity,
            currency,
            ts_ms: now,
            settled_cash: Some(starting + acct.cash_delta),
            unsettled_cash: Some(acct.pending.iter().map(|p| p.amount).sum()),
        })
    }

    /// Lists open orders.
    fn list_open_orders(&self, account_id: &str) -> PortResult<Vec<VenueOrderState>> {
        let mut inner = lock(&self.inner);
        Ok(inner
            .acct(account_id)
            .orders
            .iter()
            .filter(|o| o.open())
            .map(SimOrder::state)
            .collect())
    }

    /// Lists non-flat positions.
    fn list_positions(&self, account_id: &str) -> PortResult<Vec<VenuePosition>> {
        let mut inner = lock(&self.inner);
        let acct = inner.acct(account_id);
        let mut positions: Vec<VenuePosition> = acct
            .positions
            .iter()
            .filter(|(_, (q, _))| !q.is_zero())
            .map(|(instrument_id, (q, e))| VenuePosition {
                instrument_id: instrument_id.clone(),
                signed_qty: *q,
                entry_price: *e,
                unmanaged_note: None,
            })
            .collect();
        positions.extend(acct.extra_positions.iter().cloned());
        Ok(positions)
    }

    /// Lists fills at or after `since_ms`, in time order.
    fn list_recent_fills(&self, account_id: &str, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        let mut inner = lock(&self.inner);
        Ok(inner
            .acct(account_id)
            .fills
            .iter()
            .filter(|f| f.ts_ms >= since_ms)
            .cloned()
            .collect())
    }

    /// Accepts and possibly fills an order; a known client id returns the
    /// existing order's state (idempotent).
    fn submit_order(&self, request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        self.submit_calls.fetch_add(1, Ordering::SeqCst);
        let mut inner = lock(&self.inner);
        if inner.faults.unavailable {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::VenueUnavailable,
                format!("{} unavailable", self.name),
            ));
        }
        if inner.faults.timeout_before_next > 0 {
            inner.faults.timeout_before_next -= 1;
            return Err(ExecutionError::adapter_timeout(
                "submit timed out before ACK",
            ));
        }
        let account_id = request.account_id.as_str();
        if let Some(index) = inner.acct(account_id).index(&request.client_order_id) {
            let state = inner.acct(account_id).orders[index].state();
            return Ok(VenueSubmitResult {
                accepted: true,
                state,
                fills: Vec::new(),
            });
        }
        let now = self.clock.now_ms();
        inner.seq += 1;
        let order = SimOrder {
            request: request.clone(),
            exchange_order_id: format!("{}-{}", self.name, inner.seq),
            status: OrderState::Acknowledged,
            filled: Decimal::ZERO,
            triggered: false,
            reason: None,
            ts_ms: now,
            accepted_ms: now,
            expires_at_ms: None,
        };
        inner.acct(account_id).orders.push(order);
        let index = inner.acct(account_id).orders.len() - 1;
        if inner.faults.reject_next > 0 {
            inner.faults.reject_next -= 1;
            let order = &mut inner.acct(account_id).orders[index];
            order.status = OrderState::Rejected;
            order.reason = Some("simulated venue reject".to_owned());
            inner.emit_order(account_id, index);
            let state = inner.acct(account_id).orders[index].state();
            return Ok(VenueSubmitResult {
                accepted: false,
                state,
                fills: Vec::new(),
            });
        }
        let fills = self.process(&mut inner, account_id, index, true);
        if inner.faults.drop_ack_next > 0 {
            inner.faults.drop_ack_next -= 1;
            return Err(ExecutionError::adapter_timeout("ACK lost after acceptance"));
        }
        let state = inner.acct(account_id).orders[index].state();
        Ok(VenueSubmitResult {
            accepted: true,
            state,
            fills,
        })
    }

    /// Cancels an open order; venue truth decides cancel/fill races.
    fn cancel_order(&self, account_id: &str, client_order_id: &str) -> PortResult<VenueOrderState> {
        let mut inner = lock(&self.inner);
        let Some(index) = inner.acct(account_id).index(client_order_id) else {
            return Err(ExecutionError::new(ErrorCode::NotFound, "unknown order"));
        };
        if inner.faults.fill_before_cancel_next > 0 && inner.acct(account_id).orders[index].open() {
            inner.faults.fill_before_cancel_next -= 1;
            let request = inner.acct(account_id).orders[index].request.clone();
            let price = request.limit_price.or_else(|| {
                self.quote(&request.instrument_id, true)
                    .and_then(|q| q.reference_price())
            });
            if let Some(price) = price {
                let filled = inner.acct(account_id).orders[index].filled;
                self.fill(
                    &mut inner,
                    account_id,
                    index,
                    request.quantity_base - filled,
                    price,
                    true,
                    FillTerms::default(),
                );
            }
        }
        if inner.acct(account_id).orders[index].open() {
            let now = self.clock.now_ms();
            let order = &mut inner.acct(account_id).orders[index];
            order.status = OrderState::Canceled;
            order.reason = Some("canceled by user".to_owned());
            order.ts_ms = now;
            inner.emit_order(account_id, index);
        }
        if inner.faults.cancel_timeout_next > 0 {
            inner.faults.cancel_timeout_next -= 1;
            return Err(ExecutionError::adapter_timeout("cancel response lost"));
        }
        Ok(inner.acct(account_id).orders[index].state())
    }

    /// Amends an open order.
    fn amend_order(
        &self,
        account_id: &str,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        let now = self.clock.now_ms();
        let mut inner = lock(&self.inner);
        let acct = inner.acct(account_id);
        let Some(order) = acct
            .orders
            .iter_mut()
            .find(|o| o.request.client_order_id == client_order_id && o.open())
        else {
            return Err(ExecutionError::new(
                ErrorCode::Conflict,
                "order is not open",
            ));
        };
        if limit_price.is_some() {
            order.request.limit_price = limit_price;
        }
        if trigger_price.is_some() {
            order.request.trigger_price = trigger_price;
        }
        if let Some(quantity) = quantity_base {
            order.request.quantity_base = quantity;
        }
        order.ts_ms = now;
        Ok(order.state())
    }

    /// Queries by client id.
    fn get_order_by_client_id(
        &self,
        account_id: &str,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let mut inner = lock(&self.inner);
        if !inner.faults.query_by_client_id {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::Unsupported,
                "client-id queries unsupported",
            ));
        }
        if inner.faults.query_fails_next > 0 {
            inner.faults.query_fails_next -= 1;
            return Err(ExecutionError::adapter_timeout("query timed out"));
        }
        let acct = inner.acct(account_id);
        Ok(acct.index(client_order_id).map(|i| acct.orders[i].state()))
    }

    /// Returns the acceptance time and trigger flag of a held order.
    fn simulated_order(&self, account_id: &str, client_order_id: &str) -> Option<OrderRecord> {
        let inner = lock(&self.inner);
        let (_, acct) = inner.accounts.iter().find(|(id, _)| id == account_id)?;
        let order = &acct.orders[acct.index(client_order_id)?];
        Some(OrderRecord {
            accepted_ms: order.accepted_ms,
            triggered: order.triggered,
        })
    }

    /// Reads the positions (extra holdings included) and fill ids of
    /// `account_id` under one lock.
    fn reconcile_view(&self, account_id: &str) -> Option<SimulatorView> {
        let mut inner = lock(&self.inner);
        let restored_fill_seq = inner.restored_fill_seq;
        let acct = inner.acct(account_id);
        let mut positions: Vec<VenuePosition> = acct
            .positions
            .iter()
            .filter(|(_, (q, _))| !q.is_zero())
            .map(|(instrument_id, (q, e))| VenuePosition {
                instrument_id: instrument_id.clone(),
                signed_qty: *q,
                entry_price: *e,
                unmanaged_note: None,
            })
            .collect();
        positions.extend(acct.extra_positions.iter().cloned());
        Some(SimulatorView {
            positions,
            fill_ids: acct
                .fills
                .iter()
                .map(|f| f.exchange_fill_id.clone())
                .collect(),
            restored_fill_seq,
        })
    }

    /// Returns the settlement of a securities fill.
    fn simulated_settlement(&self, account_id: &str, exchange_fill_id: &str) -> Option<Settlement> {
        let inner = lock(&self.inner);
        let (_, acct) = inner.accounts.iter().find(|(id, _)| id == account_id)?;
        acct.settlements.get(exchange_fill_id).copied()
    }
}
