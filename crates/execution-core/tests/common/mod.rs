// SPDX-License-Identifier: AGPL-3.0-only
//! Shared fixtures of the execution-core integration tests.
//!
//! Ports of the Python test helpers: `joseph_execution.testing.equities`
//! (securities instruments, Taipei and New York wall clocks, exchange
//! sessions), the broker capability tables of
//! `adapters.brokers.capabilities`, the mock crypto instruments and the
//! quote-and-book synthesis of `adapters.market_static`, plus account,
//! capability and contract-schema helpers. Each test binary uses a subset,
//! so unused items are allowed.

#![allow(dead_code)]

pub mod schema;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use joseph_execution_core::domain::accounts::{Account, TradingCapabilities};
use joseph_execution_core::domain::equities::Date;
use joseph_execution_core::domain::market::{
    BookView, InstrumentMeta, MarketQuote, TickStep, TradingSession,
};
use joseph_execution_core::enums::{
    AccountStatus, AssetClass, FeedState, InstrumentStatus, MarginMode, OrderMode, OrderType,
    TimeInForce, TradingStatus,
};
use joseph_execution_core::error::ExecutionError;
use joseph_execution_core::memory::{ManualClock, StaticMarketData};
use joseph_execution_core::paper::PaperVenue;
use joseph_execution_core::ports::{MarketData, PortResult};
use rust_decimal::Decimal;

/// TSMC on TWSE.
pub const TSMC: &str = "twse:stock:2330";
/// Yuanta Taiwan 50 ETF on TWSE.
pub const YUANTA_50: &str = "twse:etf:0050";
/// GlobalWafers on TPEx.
pub const GLOBALWAFERS: &str = "tpex:stock:6488";
/// Yuanta US 20+ year Treasury bond ETF on TPEx.
pub const YUANTA_US20: &str = "tpex:etf:00679B";
/// Apple on Nasdaq.
pub const AAPL: &str = "nasdaq:stock:AAPL";
/// SPDR S&P 500 ETF on NYSE.
pub const SPY: &str = "nyse:etf:SPY";
/// iShares US Treasury Bond ETF on Cboe BZX.
pub const GOVT: &str = "cboe:etf:GOVT";
/// The 10-year Treasury yield series (never tradable).
pub const UST10Y: &str = "treasury:rate:UST10Y";
/// The mock BTC perpetual.
pub const BTC: &str = "mock:perp:BTCUSD";

/// Milliseconds in one day.
pub const DAY_MS: i64 = 86_400_000;
/// Milliseconds in one hour.
pub const HOUR_MS: i64 = 3_600_000;

/// Parses the decimal literal `text` of a test.
pub fn d(text: &str) -> Decimal {
    text.parse().expect("test decimals are valid")
}

/// Returns the epoch day number of the civil date `year`-`month`-`day`.
pub fn ymd(year: i64, month: i64, day: i64) -> i64 {
    // Howard Hinnant's days_from_civil.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Returns the weekday of the epoch day `day`, 0 for Monday to 6 for Sunday.
pub fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

/// Formats the epoch day `day` as an ISO date (`YYYY-MM-DD`).
pub fn iso(day: i64) -> String {
    let date = Date::from_epoch_days(day);
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

/// Returns the epoch milliseconds of `hour`:`minute` on epoch day `day` in
/// a fixed zone `offset_hours` from UTC (Python `testing.equities.at`).
pub fn at(day: i64, hour: i64, minute: i64, offset_hours: i64) -> i64 {
    day * DAY_MS + (hour - offset_hours) * HOUR_MS + minute * 60_000
}

/// Returns the epoch milliseconds of a Taipei (UTC+8) wall-clock time
/// `hour`:`minute` on epoch day `day`.
pub fn taipei(day: i64, hour: i64, minute: i64) -> i64 {
    at(day, hour, minute, 8)
}

/// Returns the epoch milliseconds of a New York winter (UTC-5)
/// wall-clock time `hour`:`minute` on epoch day `day`.
pub fn new_york(day: i64, hour: i64, minute: i64) -> i64 {
    at(day, hour, minute, -5)
}

/// Lists the weekdays among the `days` calendar days from epoch day `start`.
fn weekdays(start: i64, days: i64) -> Vec<i64> {
    (start..start + days).filter(|d| weekday(*d) < 5).collect()
}

/// Builds TWSE sessions (09:00-13:30 Taipei) on the weekdays among the
/// `days` calendar days from epoch day `start`.
pub fn xtai_sessions(start: i64, days: i64) -> Vec<TradingSession> {
    weekdays(start, days)
        .into_iter()
        .map(|day| TradingSession {
            day: iso(day),
            open_ms: taipei(day, 9, 0),
            close_ms: taipei(day, 13, 30),
        })
        .collect()
}

/// Builds NYSE sessions (09:30-16:00 New York, winter) on the weekdays
/// among the `days` calendar days from epoch day `start`.
pub fn xnys_sessions(start: i64, days: i64) -> Vec<TradingSession> {
    weekdays(start, days)
        .into_iter()
        .map(|day| TradingSession {
            day: iso(day),
            open_ms: new_york(day, 9, 30),
            close_ms: new_york(day, 16, 0),
        })
        .collect()
}

/// Builds a tick ladder from `(min_price, tick_size)` text pairs `steps`.
fn ladder(steps: &[(&str, &str)]) -> Vec<TickStep> {
    steps
        .iter()
        .map(|(min_price, tick_size)| TickStep {
            min_price: d(min_price),
            tick_size: d(tick_size),
        })
        .collect()
}

/// Returns the TWSE and TPEx stock tick ladder.
pub fn taiwan_stock_ladder() -> Vec<TickStep> {
    ladder(&[
        ("0", "0.01"),
        ("10", "0.05"),
        ("50", "0.1"),
        ("100", "0.5"),
        ("500", "1"),
        ("1000", "5"),
    ])
}

/// Returns the TWSE and TPEx ETF tick ladder.
pub fn taiwan_etf_ladder() -> Vec<TickStep> {
    ladder(&[("0", "0.01"), ("50", "0.05")])
}

/// Builds Taiwan listing metadata of `symbol` on `venue` (`twse` or
/// `tpex`, listed as `listing`): an ETF when `etf`, with the 10% daily
/// limit when `limited`, of `asset_class`.
fn taiwan(
    venue: &str,
    listing: &str,
    symbol: &str,
    etf: bool,
    limited: bool,
    asset_class: AssetClass,
) -> InstrumentMeta {
    let kind = if etf { "etf" } else { "stock" };
    let mut meta = InstrumentMeta::new(
        &format!("{venue}:{kind}:{symbol}"),
        venue,
        d("0.01"),
        Decimal::ONE,
        Decimal::ONE,
        InstrumentStatus::Trading,
    );
    meta.quote = "TWD".to_owned();
    meta.calendar = "XTAI".to_owned();
    meta.listing_exchange = Some(listing.to_owned());
    meta.tick_ladder = if etf {
        taiwan_etf_ladder()
    } else {
        taiwan_stock_ladder()
    };
    meta.price_limit_pct = limited.then(|| Decimal::from(10));
    meta.board_lot = Some(Decimal::from(1000));
    meta.asset_class = asset_class;
    meta
}

/// Builds TWSE metadata of `symbol` (an ETF when `etf`) of `asset_class`.
pub fn twse_with(symbol: &str, etf: bool, asset_class: AssetClass) -> InstrumentMeta {
    taiwan("twse", "TWSE", symbol, etf, true, asset_class)
}

/// Builds TWSE metadata of TSMC (2330).
pub fn twse() -> InstrumentMeta {
    twse_with("2330", false, AssetClass::Equity)
}

/// Builds TPEx metadata of `symbol` (an ETF when `etf`, with the daily
/// limit when `limited`) of `asset_class`.
pub fn tpex_with(
    symbol: &str,
    etf: bool,
    limited: bool,
    asset_class: AssetClass,
) -> InstrumentMeta {
    taiwan("tpex", "TPEx", symbol, etf, limited, asset_class)
}

/// Builds TPEx metadata of GlobalWafers (6488).
pub fn tpex() -> InstrumentMeta {
    tpex_with("6488", false, true, AssetClass::Equity)
}

/// Builds US-listed metadata of `instrument_id` listed on `listing`
/// (cent ticks, single shares, no daily limit, XNYS calendar).
pub fn us_with(instrument_id: &str, listing: &str) -> InstrumentMeta {
    let venue = instrument_id.split(':').next().unwrap_or_default();
    let mut meta = InstrumentMeta::new(
        instrument_id,
        venue,
        d("0.01"),
        Decimal::ONE,
        Decimal::ONE,
        InstrumentStatus::Trading,
    );
    meta.quote = "USD".to_owned();
    meta.calendar = "XNYS".to_owned();
    meta.listing_exchange = Some(listing.to_owned());
    meta
}

/// Builds Nasdaq metadata of Apple.
pub fn us() -> InstrumentMeta {
    us_with(AAPL, "Nasdaq")
}

/// Builds the 10-year Treasury yield series metadata.
pub fn treasury() -> InstrumentMeta {
    let mut meta = InstrumentMeta::new(
        UST10Y,
        "treasury",
        d("0.01"),
        Decimal::ONE,
        Decimal::ONE,
        InstrumentStatus::Trading,
    );
    meta.calendar = "USBOND".to_owned();
    meta
}

/// Builds mock perpetual metadata of `instrument_id` with `tick`, `lot`
/// (also the minimum quantity) and `max_leverage`, minimum notional 5.
fn mock_perp(instrument_id: &str, tick: &str, lot: &str, max_leverage: &str) -> InstrumentMeta {
    let mut meta = InstrumentMeta::new(
        instrument_id,
        "mock",
        d(tick),
        d(lot),
        d(lot),
        InstrumentStatus::Trading,
    );
    meta.min_notional = Some(Decimal::from(5));
    meta.max_leverage = Some(d(max_leverage));
    meta
}

/// Returns the mock crypto instruments with their demo marks
/// (`market_static.MOCK_INSTRUMENTS`).
pub fn mock_instruments() -> Vec<(InstrumentMeta, Decimal)> {
    vec![
        (mock_perp(BTC, "0.1", "0.001", "50"), d("95000")),
        (
            mock_perp("mock:perp:ETHUSD", "0.01", "0.01", "50"),
            d("3400"),
        ),
        (
            mock_perp("mock:perp:SOLUSD", "0.001", "0.1", "20"),
            d("180"),
        ),
    ]
}

/// Builds the mock BTC perpetual metadata.
pub fn btc_meta() -> InstrumentMeta {
    mock_perp(BTC, "0.1", "0.001", "50")
}

/// Builds an account `account_id` of tenant `tenant_id` on `venue`
/// labeled `label` in `status`, allowing `modes`, holding `currency`,
/// created at 1 with `starting_equity`, a paper account when `is_paper`.
#[allow(clippy::too_many_arguments)]
pub fn account(
    account_id: &str,
    tenant_id: &str,
    venue: &str,
    label: &str,
    status: AccountStatus,
    modes: &[OrderMode],
    currency: &str,
    starting_equity: Option<Decimal>,
    is_paper: bool,
) -> Account {
    Account {
        account_id: account_id.to_owned(),
        tenant_id: tenant_id.to_owned(),
        venue: venue.to_owned(),
        label: label.to_owned(),
        status,
        modes: modes.to_vec(),
        currency: currency.to_owned(),
        created_at_ms: 1,
        starting_equity,
        is_paper,
        credential_id: None,
        withdrawal_disabled: false,
    }
}

/// Builds the crypto capabilities of the Python risk tests: every order
/// type and time in force, native reduce-only and protection, amend,
/// one-way positions and isolated margin only.
pub fn crypto_caps() -> TradingCapabilities {
    let mut caps = TradingCapabilities::full("mock", TradingStatus::Available);
    caps.margin_modes = vec![MarginMode::Isolated];
    caps
}

/// Returns Interactive Brokers capabilities, allowing shorts when
/// `short_selling`, against the paper account when `simulation`
/// (`capabilities.ibkr`).
pub fn ibkr_caps(short_selling: bool, simulation: bool) -> TradingCapabilities {
    let mut caps = TradingCapabilities::full("ibkr", TradingStatus::Available);
    caps.order_types = vec![
        OrderType::Market,
        OrderType::Limit,
        OrderType::StopMarket,
        OrderType::StopLimit,
    ];
    caps.time_in_force = vec![TimeInForce::Day, TimeInForce::Gtc, TimeInForce::Ioc];
    caps.native_reduce_only = false;
    caps.margin_modes = Vec::new();
    caps.notes = vec![
        "Interactive Brokers through IB Gateway/TWS (ib_async): SMART routing with the \
         listing exchange as primaryExchange; client order id in orderRef; stop orders are \
         held by IBKR."
            .to_owned(),
        "Outside-RTH applies to limit and stop-limit orders; IBKR queues DAY market orders \
         placed while closed for the open."
            .to_owned(),
    ];
    caps.tradable_venues = vec!["nasdaq".into(), "nyse".into(), "cboe".into()];
    caps.cash_account = !short_selling;
    caps.short_selling = short_selling;
    caps.outside_rth = true;
    caps.odd_lot = false;
    caps.queue_market_when_closed = true;
    caps.simulation = simulation;
    caps.currencies = vec!["USD".to_owned()];
    caps
}

/// Returns Interactive Brokers cash-account paper capabilities.
pub fn ibkr() -> TradingCapabilities {
    ibkr_caps(false, true)
}

/// Returns SinoPac Shioaji capabilities, in simulation mode when
/// `simulation` (`capabilities.sinopac`).
pub fn sinopac_caps(simulation: bool) -> TradingCapabilities {
    let mut caps = TradingCapabilities::full("sinopac", TradingStatus::Available);
    caps.order_types = vec![OrderType::Market, OrderType::Limit];
    caps.time_in_force = vec![TimeInForce::Day, TimeInForce::Ioc, TimeInForce::Fok];
    caps.native_reduce_only = false;
    caps.native_stop_loss = false;
    caps.native_take_profit = false;
    caps.margin_modes = Vec::new();
    caps.client_order_id = false;
    caps.notes = vec![
        "SinoPac Shioaji: stock orders with price_type LMT/MKT, order_type ROD (DAY)/IOC/FOK, \
         order_lot Common (board lots of 1000 shares) or IntradayOdd (1-999 shares, limit ROD \
         only), order_cond Cash."
            .to_owned(),
        "Shioaji keeps no client order id; Joseph tags orders with a 6-character custom_field \
         and tracks the trade id. Stop orders and brackets are not available."
            .to_owned(),
        "Deal reports carry no fees: commission (0.1425% maximum) and transaction tax (0.3% \
         stocks, 0.1% ETFs) are estimated."
            .to_owned(),
        "TWSE codes resolve in Shioaji's Stocks.TSE contracts and TPEx codes in Stocks.OTC; \
         emerging-board (OES) stocks are not routed."
            .to_owned(),
    ];
    caps.tradable_venues = vec!["twse".into(), "tpex".into()];
    caps.cash_account = true;
    caps.short_selling = false;
    caps.outside_rth = false;
    caps.odd_lot = true;
    caps.queue_market_when_closed = false;
    caps.simulation = simulation;
    caps.currencies = vec!["TWD".to_owned()];
    caps
}

/// Returns SinoPac simulation capabilities.
pub fn sinopac() -> TradingCapabilities {
    sinopac_caps(true)
}

/// Builds a quote of `instrument_id` in `feed_state` at `as_of_ms` with
/// `mark`, `last`, `bid` and `ask` (decimal texts).
pub fn quote(
    instrument_id: &str,
    feed_state: FeedState,
    as_of_ms: i64,
    prices: [&str; 4],
) -> MarketQuote {
    let [mark, last, bid, ask] = prices;
    MarketQuote {
        instrument_id: instrument_id.to_owned(),
        feed_state,
        as_of_ms,
        mark: Some(d(mark)),
        last: Some(d(last)),
        best_bid: Some(d(bid)),
        best_ask: Some(d(ask)),
    }
}

/// Builds a fresh one-level book of `instrument_id` at `as_of_ms` with
/// `bid` and `ask` levels of `(price, size)` texts.
pub fn book(instrument_id: &str, as_of_ms: i64, bid: (&str, &str), ask: (&str, &str)) -> BookView {
    BookView {
        instrument_id: instrument_id.to_owned(),
        bids: vec![(d(bid.0), d(bid.1))],
        asks: vec![(d(ask.0), d(ask.1))],
        as_of_ms,
        stale: false,
    }
}

/// Locks `mutex`, recovering the data of a poisoned lock.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A static market with a manual clock, mirroring the Python
/// `StaticMarketDataGateway`: marks become DEMO quotes one tick either side
/// and 20-level books of 1000 lots per level.
#[derive(Debug, Clone)]
pub struct Market {
    /// Market data shared with the code under test.
    pub data: Arc<StaticMarketData>,
    /// Clock shared with the code under test.
    pub clock: Arc<ManualClock>,
}

impl Market {
    /// Builds a market at `now_ms` holding the mock crypto instruments at
    /// their demo marks.
    pub fn new(now_ms: i64) -> Self {
        let market = Self {
            data: Arc::new(StaticMarketData::default()),
            clock: Arc::new(ManualClock::new(now_ms)),
        };
        for (meta, mark) in mock_instruments() {
            market.add_instrument(meta, Some(mark));
        }
        market
    }

    /// Sets the quote of the registered `instrument_id` around `mark`
    /// rounded to its tick, one tick either side, with the synthesized book.
    pub fn set_mark(&self, instrument_id: &str, mark: Decimal) {
        let meta = lock(&self.data.instruments)
            .get(instrument_id)
            .cloned()
            .expect("set_mark needs a registered instrument");
        let tick = meta.tick_for(mark);
        let mark =
            joseph_execution_core::decimals::round_to_step(mark, tick).expect("ticks are positive");
        let (bid, ask) = (mark - tick, mark + tick);
        self.data.set_quote(MarketQuote {
            instrument_id: instrument_id.to_owned(),
            feed_state: FeedState::Demo,
            as_of_ms: self.now_ms(),
            mark: Some(mark),
            last: Some(mark),
            best_bid: Some(bid),
            best_ask: Some(ask),
        });
        let size = meta.lot_size * Decimal::from(1000);
        let (bid_tick, ask_tick) = (meta.tick_for(bid), meta.tick_for(ask));
        let levels = (0..20_i64).map(Decimal::from);
        self.data.set_book(BookView {
            instrument_id: instrument_id.to_owned(),
            bids: levels.clone().map(|i| (bid - bid_tick * i, size)).collect(),
            asks: levels.map(|i| (ask + ask_tick * i, size)).collect(),
            as_of_ms: self.now_ms(),
            stale: false,
        });
    }

    /// Registers `meta`, quoted around `mark` when given.
    pub fn add_instrument(&self, meta: InstrumentMeta, mark: Option<Decimal>) {
        let instrument_id = meta.instrument_id.clone();
        self.data.set_instrument(meta);
        if let Some(mark) = mark {
            self.set_mark(&instrument_id, mark);
        }
    }

    /// Sets (or with `None` removes) the previous close `close` of
    /// `instrument_id`.
    pub fn set_previous_close(&self, instrument_id: &str, close: Option<Decimal>) {
        match close {
            Some(close) => self.data.set_previous_close(instrument_id, close),
            None => {
                lock(&self.data.previous_closes).remove(instrument_id);
            }
        }
    }

    /// Replaces the `sessions` of `calendar`.
    pub fn set_sessions(&self, calendar: &str, sessions: Vec<TradingSession>) {
        self.data.set_sessions(calendar, sessions);
    }

    /// Makes every market-data call fail when `unavailable`.
    pub fn set_unavailable(&self, unavailable: bool) {
        *lock(&self.data.failing) = unavailable;
    }

    /// Returns the clock time.
    pub fn now_ms(&self) -> i64 {
        use joseph_execution_core::ports::Clock;
        self.clock.now_ms()
    }

    /// Sets the clock to `now_ms`.
    pub fn set_now(&self, now_ms: i64) {
        self.clock.set(now_ms);
    }

    /// Registers the TWSE, TPEx and US instruments, quotes, closes and the
    /// 21 days of XTAI and XNYS sessions from epoch day `start`
    /// (`testing.equities.install` with its default marks).
    pub fn install_equities(&self, start: i64) {
        self.add_instrument(twse(), Some(d("600")));
        self.add_instrument(twse_with("0050", true, AssetClass::Equity), Some(d("150")));
        self.add_instrument(tpex(), Some(d("460")));
        self.add_instrument(
            tpex_with("00679B", true, false, AssetClass::Bond),
            Some(d("26")),
        );
        self.add_instrument(us(), Some(d("190")));
        self.add_instrument(us_with(SPY, "NYSE Arca"), Some(d("580")));
        self.add_instrument(us_with(GOVT, "Cboe BZX"), Some(d("23")));
        self.add_instrument(treasury(), Some(d("4.25")));
        self.set_previous_close(TSMC, Some(d("600")));
        self.set_previous_close(YUANTA_50, Some(d("150")));
        self.set_previous_close(GLOBALWAFERS, Some(d("441.5")));
        self.set_previous_close(YUANTA_US20, Some(d("26.15")));
        self.set_sessions("XTAI", xtai_sessions(start, 21));
        self.set_sessions("XNYS", xnys_sessions(start, 21));
    }

    /// Builds a paper venue named `paper` over this market and clock.
    pub fn paper(&self) -> PaperVenue {
        PaperVenue::new(self.data.clone(), self.clock.clone(), "paper")
    }
}

/// Market data that fails the calls named in `fail` and delegates the
/// others to `inner` (the Python `_FailingGateway`).
#[derive(Debug)]
pub struct FlakyMarket {
    /// Delegate.
    pub inner: Arc<StaticMarketData>,
    /// Names of the failing calls (`instrument`, `sessions`,
    /// `previous_close`).
    pub fail: Mutex<Vec<&'static str>>,
}

impl FlakyMarket {
    /// Wraps `inner` with no failing call.
    pub fn new(inner: Arc<StaticMarketData>) -> Self {
        Self {
            inner,
            fail: Mutex::new(Vec::new()),
        }
    }

    /// Makes exactly the calls named in `names` fail.
    pub fn fail_only(&self, names: &[&'static str]) {
        *lock(&self.fail) = names.to_vec();
    }

    /// Fails with `MARKET_STALE` when the call `name` is set to fail.
    fn check(&self, name: &str) -> PortResult<()> {
        if lock(&self.fail).contains(&name) {
            return Err(ExecutionError::market_data_unavailable(name));
        }
        Ok(())
    }
}

impl MarketData for FlakyMarket {
    /// Fails or returns the delegate's metadata of `instrument_id`.
    fn instrument(&self, instrument_id: &str) -> PortResult<Option<InstrumentMeta>> {
        self.check("instrument")?;
        self.inner.instrument(instrument_id)
    }

    /// Returns the delegate's quote of `instrument_id`.
    fn quote(&self, instrument_id: &str) -> PortResult<Option<MarketQuote>> {
        self.inner.quote(instrument_id)
    }

    /// Returns the delegate's book of `instrument_id` up to `depth` levels.
    fn order_book(&self, instrument_id: &str, depth: usize) -> PortResult<Option<BookView>> {
        self.inner.order_book(instrument_id, depth)
    }

    /// Fails or returns the delegate's sessions of `calendar` overlapping
    /// `[start_ms, end_ms)`.
    fn sessions(
        &self,
        calendar: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> PortResult<Option<Vec<TradingSession>>> {
        self.check("sessions")?;
        self.inner.sessions(calendar, start_ms, end_ms)
    }

    /// Fails or returns the delegate's previous close of `instrument_id`.
    fn previous_close(&self, instrument_id: &str) -> PortResult<Option<Decimal>> {
        self.check("previous_close")?;
        self.inner.previous_close(instrument_id)
    }
}
