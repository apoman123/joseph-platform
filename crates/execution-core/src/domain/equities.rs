// SPDX-License-Identifier: AGPL-3.0-only
//! Rules for exchange-listed securities and broker routing.
//!
//! Pure functions shared by the Risk Gateway, the OMS and the paper
//! simulator: routing (crypto accounts trade their own venue, brokers the
//! exchanges they serve, paper accounts their own currency, rates never),
//! sessions, DAY expiry and settlement, tick ladders and daily price limits,
//! board and odd lots, and Taiwan brokerage fees and transaction tax by
//! trade date. Sources and dates are documented in the Python module
//! `joseph_execution.domain.equities`.

use rust_decimal::Decimal;

use crate::decimals::{self, HUNDRED};
use crate::domain::market::{InstrumentMeta, TradingSession};
use crate::enums::{AssetClass, OrderSide};
use crate::error::ExecutionError;

/// Venues whose accounts trade the venue's own instruments.
pub const CRYPTO_VENUES: &[&str] = &["binance", "hyperliquid", "lighter", "bitget", "mexc"];

/// Securities exchanges reached through a broker.
pub const EXCHANGE_VENUES: &[&str] = &["twse", "tpex", "nasdaq", "nyse", "cboe"];

/// Taiwan exchanges: Taiwan fees and taxes, TWD, board and odd lots.
pub const TAIWAN_VENUES: &[&str] = &["twse", "tpex"];

/// Publishers of rate series that are never tradable.
pub const RATE_VENUES: &[&str] = &["treasury"];

/// Market types of exchange-listed cash securities.
pub const SECURITY_TYPES: &[&str] = &["stock", "etf"];

/// Exchange venues each broker routes orders to.
pub const BROKER_EXCHANGES: &[(&str, &[&str])] = &[
    ("ibkr", &["nasdaq", "nyse", "cboe"]),
    ("sinopac", &["twse", "tpex"]),
    ("cathay", &["twse", "tpex"]),
];

/// Settlement currency of each broker's securities account.
pub const BROKER_CURRENCY: &[(&str, &str)] =
    &[("ibkr", "USD"), ("sinopac", "TWD"), ("cathay", "TWD")];

/// Trading currency of each exchange's listings.
pub const EXCHANGE_CURRENCY: &[(&str, &str)] = &[
    ("twse", "TWD"),
    ("tpex", "TWD"),
    ("nasdaq", "USD"),
    ("nyse", "USD"),
    ("cboe", "USD"),
];

/// Settlement cycle in trading days by calendar (TWSE/TPEx T+2, US T+1).
pub const SETTLEMENT_DAYS: &[(&str, i64)] = &[("XTAI", 2), ("XNYS", 1)];

/// Human-facing names used in risk messages.
pub const DISPLAY_NAMES: &[(&str, &str)] = &[
    ("ibkr", "Interactive Brokers"),
    ("sinopac", "SinoPac"),
    ("cathay", "Cathay Securities"),
    ("twse", "TWSE"),
    ("tpex", "TPEx"),
    ("nasdaq", "Nasdaq"),
    ("nyse", "NYSE"),
    ("cboe", "Cboe BZX"),
    ("treasury", "US Treasury"),
];

/// Statutory maximum brokerage commission (0.1425%) before discounts.
pub const TAIWAN_BROKERAGE_RATE: Decimal = Decimal::from_parts(1425, 0, 0, false, 6);

/// Sale tax on shares: 證券交易稅條例 §2(1), 0.3%.
pub const TAIWAN_STOCK_TAX_RATE: Decimal = Decimal::from_parts(3, 0, 0, false, 3);

/// Sale tax on ETF units: §2(2), 0.1%.
pub const TAIWAN_ETF_TAX_RATE: Decimal = Decimal::from_parts(1, 0, 0, false, 3);

/// Sale tax of a same-day round trip in shares: §2-2, 0.15%.
pub const TAIWAN_DAY_TRADE_TAX_RATE: Decimal = Decimal::from_parts(15, 0, 0, false, 4);

/// Sixth code characters of ETFs outside the §2-1 bond ETF suspension
/// (leveraged, inverse, futures, active and active bond ETFs).
const NOT_INDEX_BOND_ETF: &str = "LMRSUVAD";

/// One UTC day in milliseconds.
const DAY_MS: i64 = 86_400_000;

/// Looks `key` up in a static `table`.
pub fn lookup<V: Copy>(table: &[(&str, V)], key: &str) -> Option<V> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// Returns the display name of a venue or broker `code`, else the code.
fn name(code: &str) -> &str {
    lookup(DISPLAY_NAMES, code).unwrap_or(code)
}

/// Joins `names` as plain English (`A, B and C`).
fn listing(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

/// Parts of a canonical `venue:market_type:symbol` instrument id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstrumentRef {
    /// Venue code.
    pub venue: String,
    /// Market type such as `perp` or `stock`.
    pub market_type: String,
    /// Venue-native symbol (keeps any further `:`).
    pub symbol: String,
}

/// Splits `instrument_id` leniently (missing parts become empty).
pub fn parse_instrument_id(instrument_id: &str) -> InstrumentRef {
    let (venue, rest) = instrument_id.split_once(':').unwrap_or((instrument_id, ""));
    let (market_type, symbol) = rest.split_once(':').unwrap_or((rest, ""));
    InstrumentRef {
        venue: venue.to_owned(),
        market_type: market_type.to_owned(),
        symbol: symbol.to_owned(),
    }
}

/// Checks whether `instrument_id` is an exchange-listed cash security.
pub fn is_security(instrument_id: &str) -> bool {
    SECURITY_TYPES.contains(&parse_instrument_id(instrument_id).market_type.as_str())
}

/// Checks whether `instrument_id` is a published, non-tradable rate.
pub fn is_rate(instrument_id: &str) -> bool {
    let parts = parse_instrument_id(instrument_id);
    RATE_VENUES.contains(&parts.venue.as_str()) || parts.market_type == "rate"
}

/// Checks whether the account `venue` is a securities broker.
pub fn is_broker(venue: &str) -> bool {
    lookup(BROKER_EXCHANGES, venue).is_some()
}

/// Checks whether `venue` is a Taiwan exchange (TWSE or TPEx).
pub fn is_taiwan(venue: &str) -> bool {
    TAIWAN_VENUES.contains(&venue)
}

/// Returns the currency `instrument_id` trades in: `quote` when given and
/// non-empty, else its exchange's currency, else `USD`.
pub fn instrument_currency(instrument_id: &str, quote: Option<&str>) -> String {
    if let Some(quote) = quote.filter(|q| !q.is_empty()) {
        return quote.to_owned();
    }
    let venue = parse_instrument_id(instrument_id).venue;
    lookup(EXCHANGE_CURRENCY, &venue)
        .unwrap_or("USD")
        .to_owned()
}

/// Routing verdict for an account and an instrument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// Whether the account may trade the instrument.
    pub allowed: bool,
    /// Plain-language explanation.
    pub message: String,
}

/// Decides whether an account on `account_venue` (paper when `is_paper`,
/// settling in `account_currency`) may trade `instrument_id`.
///
/// Rules in order: rates are never tradable; paper accounts trade exchange
/// listings in their currency and only the USD paper account trades other
/// instruments; brokers trade their exchanges; venue accounts their venue.
pub fn route(
    account_venue: &str,
    is_paper: bool,
    account_currency: &str,
    instrument_id: &str,
) -> Route {
    let parts = parse_instrument_id(instrument_id);
    let deny = |message: String| Route {
        allowed: false,
        message,
    };
    let allow = |message: String| Route {
        allowed: true,
        message,
    };
    if is_rate(instrument_id) {
        return deny(format!(
            "{instrument_id} is a published {} rate series, not a tradable instrument.",
            name(&parts.venue)
        ));
    }
    if is_paper {
        if let Some(needed) = lookup(EXCHANGE_CURRENCY, &parts.venue) {
            if needed != account_currency {
                return deny(format!(
                    "{} listings settle in {needed}; this paper account holds {account_currency}. \
                     Use the {needed} paper account.",
                    name(&parts.venue)
                ));
            }
            return allow(format!("Paper {} trading.", name(&parts.venue)));
        }
        if account_currency != "USD" {
            return deny(format!(
                "The {account_currency} paper account trades {account_currency} securities only."
            ));
        }
        return allow("Paper trading on a simulated venue.".to_owned());
    }
    if let Some(served) = lookup(BROKER_EXCHANGES, account_venue) {
        if !served.contains(&parts.venue.as_str()) {
            let names: Vec<&str> = served.iter().map(|v| name(v)).collect();
            return deny(format!(
                "{} accounts route {} listings; {instrument_id} is not one of them.",
                name(account_venue),
                listing(&names)
            ));
        }
        return allow(format!(
            "Routed to {} via {}.",
            name(&parts.venue),
            name(account_venue)
        ));
    }
    if parts.venue != account_venue {
        let listed = if parts.venue.is_empty() {
            "unknown"
        } else {
            parts.venue.as_str()
        };
        return deny(format!(
            "{account_venue} accounts trade {account_venue} instruments only; \
             {instrument_id} is listed on {listed}."
        ));
    }
    allow(format!("Order goes to {account_venue}."))
}

/// Rounds `price` to the nearest tick of its ladder rung in `instrument`
/// (half-even on a tie).
///
/// # Errors
///
/// `VALIDATION_FAILED` when the tick at `price` is not positive.
pub fn round_to_tick(
    price: Decimal,
    instrument: &InstrumentMeta,
) -> Result<Decimal, ExecutionError> {
    decimals::round_to_step(price, instrument.tick_for(price))
}

/// Checks `price` against the ladder-aware tick grid of `instrument`.
pub fn on_tick(price: Decimal, instrument: &InstrumentMeta) -> bool {
    decimals::is_multiple(price, instrument.tick_for(price))
}

/// The daily price limits of one session, both inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PriceLimits {
    /// Reference price (previous close).
    pub reference: Decimal,
    /// Limit-down price.
    pub low: Decimal,
    /// Limit-up price.
    pub high: Decimal,
}

impl PriceLimits {
    /// Checks whether `low <= price <= high`.
    pub fn contains(&self, price: Decimal) -> bool {
        self.low <= price && price <= self.high
    }

    /// Clamps `price` into the limits.
    pub fn clamp(&self, price: Decimal) -> Decimal {
        price.max(self.low).min(self.high)
    }
}

/// Computes the daily limits of `instrument` from `reference`; limit-up
/// rounds down and limit-down up to the tick at the limit price. `None`
/// without a daily limit or with a non-positive reference.
pub fn price_limits(reference: Decimal, instrument: &InstrumentMeta) -> Option<PriceLimits> {
    let pct = instrument.price_limit_pct?;
    if reference <= Decimal::ZERO {
        return None;
    }
    let band = pct / HUNDRED;
    let raw_high = reference * (Decimal::ONE + band);
    let raw_low = reference * (Decimal::ONE - band);
    let high = decimals::floor_to_step(raw_high, instrument.tick_for(raw_high)).ok()?;
    let low = decimals::ceil_to_step(raw_low, instrument.tick_for(raw_low)).ok()?;
    Some(PriceLimits {
        reference,
        low,
        high,
    })
}

/// How a quantity relates to the board lot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LotKind {
    /// Whole board lots (or no board lot).
    Board,
    /// Below one board lot.
    Odd,
    /// More than one lot but not a whole number of lots.
    Mixed,
}

/// Classifies `quantity` against `board_lot`.
pub fn lot_kind(quantity: Decimal, board_lot: Option<Decimal>) -> LotKind {
    match board_lot {
        None => LotKind::Board,
        Some(lot) if lot <= Decimal::ZERO => LotKind::Board,
        Some(lot) if decimals::is_multiple(quantity, lot) => LotKind::Board,
        Some(lot) if quantity < lot => LotKind::Odd,
        Some(_) => LotKind::Mixed,
    }
}

/// The market state at one instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionState {
    /// Whether a session is in progress.
    pub open: bool,
    /// The session in progress, if any.
    pub current: Option<TradingSession>,
    /// The next session to open, if known.
    pub next_session: Option<TradingSession>,
}

/// Finds the session of `sessions` in progress at `now_ms` and the next.
pub fn session_state(sessions: &[TradingSession], now_ms: i64) -> SessionState {
    let mut ordered = sessions.to_vec();
    ordered.sort_by_key(|s| s.open_ms);
    let current = ordered.iter().find(|s| s.contains(now_ms)).cloned();
    let next_session = ordered.iter().find(|s| s.open_ms > now_ms).cloned();
    SessionState {
        open: current.is_some(),
        current,
        next_session,
    }
}

/// Returns when a DAY order accepted at `accepted_ms` expires: the close of
/// the session in progress, else of the next session.
pub fn day_order_expiry(sessions: &[TradingSession], accepted_ms: i64) -> Option<i64> {
    let state = session_state(sessions, accepted_ms);
    state.current.or(state.next_session).map(|s| s.close_ms)
}

/// Returns when a trade at `trade_ms` settles: the open of the T+`days`
/// session, or `None` when `sessions` do not reach it.
pub fn settlement_ms(sessions: &[TradingSession], trade_ms: i64, days: i64) -> Option<i64> {
    let mut ordered = sessions.to_vec();
    ordered.sort_by_key(|s| s.open_ms);
    let started = ordered.iter().rposition(|s| s.open_ms <= trade_ms)?;
    let target = usize::try_from(i64::try_from(started).ok()? + days).ok()?;
    ordered.get(target).map(|s| s.open_ms)
}

/// Approximates settlement of a trade at `trade_ms` by skipping weekends
/// (UTC dates) until `days` weekdays have passed.
pub fn fallback_settlement_ms(trade_ms: i64, days: i64) -> i64 {
    let mut result = trade_ms;
    let mut remaining = days;
    while remaining > 0 {
        result += DAY_MS;
        let weekday = (result.div_euclid(DAY_MS) + 3).rem_euclid(7);
        if weekday < 5 {
            remaining -= 1;
        }
    }
    result
}

/// The cash buying power of a securities (cash) account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CashBalance {
    /// Currency of the amounts.
    pub currency: String,
    /// Cash available for new purchases after open orders.
    pub available: Decimal,
    /// Settled cash, if known.
    pub settled: Option<Decimal>,
    /// Net unsettled amount (negative = payable), if known.
    pub unsettled: Option<Decimal>,
    /// Source of the figures: an adapter name, or `joseph` when local.
    pub source: String,
}

impl CashBalance {
    /// Returns a locally computed balance of `available` in `currency`.
    pub fn local(currency: &str, available: Decimal) -> Self {
        Self {
            currency: currency.to_owned(),
            available,
            settled: None,
            unsettled: None,
            source: "joseph".to_owned(),
        }
    }
}

/// A calendar date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    /// Year.
    pub year: i64,
    /// Month 1-12.
    pub month: u32,
    /// Day 1-31.
    pub day: u32,
}

impl Date {
    /// Returns the date `year`-`month`-`day`.
    pub const fn new(year: i64, month: u32, day: u32) -> Self {
        Self { year, month, day }
    }

    /// Returns the proleptic Gregorian date `days` after 1970-01-01.
    pub fn from_epoch_days(days: i64) -> Self {
        // Howard Hinnant's civil_from_days.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        Self {
            year,
            month: u32::try_from(month).unwrap_or(1),
            day: u32::try_from(day).unwrap_or(1),
        }
    }
}

/// Formats `ts_ms` as `YYYY-MM-DD HH:MM UTC` for messages.
pub fn utc_minute_text(ts_ms: i64) -> String {
    let days = ts_ms.div_euclid(DAY_MS);
    let in_day = ts_ms.rem_euclid(DAY_MS) / 60_000;
    let date = Date::from_epoch_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        date.year,
        date.month,
        date.day,
        in_day / 60,
        in_day % 60
    )
}

/// Returns the Taipei (UTC+8, no daylight saving) date of `ts_ms`.
pub fn taipei_date(ts_ms: i64) -> Date {
    Date::from_epoch_days((ts_ms + 8 * 3_600_000).div_euclid(DAY_MS))
}

/// A range of Taipei trade dates, both inclusive, for a tax rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaxWindow {
    /// First trade date.
    pub first: Date,
    /// Last trade date.
    pub last: Date,
}

impl TaxWindow {
    /// Checks whether `day` falls inside the window.
    pub fn contains(&self, day: Date) -> bool {
        self.first <= day && day <= self.last
    }
}

/// §2-1(2): no tax on bond ETF sales, 2017-01-01 through 2026-12-31.
pub const BOND_ETF_TAX_SUSPENSION: TaxWindow = TaxWindow {
    first: Date::new(2017, 1, 1),
    last: Date::new(2026, 12, 31),
};

/// §2-2: the 0.15% day-trade rate for brokered trades, through 2027-12-31.
pub const DAY_TRADE_TAX_REDUCTION: TaxWindow = TaxWindow {
    first: Date::new(2017, 4, 28),
    last: Date::new(2027, 12, 31),
};

/// Which securities transaction tax a TWSE/TPEx sale pays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaiwanTaxClass {
    /// Shares.
    Stock,
    /// ETF units.
    Etf,
    /// Index bond ETF units.
    BondEtf,
}

/// Classifies `instrument_id` with `asset_class` for the transaction tax:
/// bond ETFs are `BOND` ETFs less the codes §2-1 excludes.
pub fn taiwan_tax_class(instrument_id: &str, asset_class: Option<AssetClass>) -> TaiwanTaxClass {
    let parts = parse_instrument_id(instrument_id);
    if parts.market_type != "etf" {
        return TaiwanTaxClass::Stock;
    }
    let sixth: String = parts.symbol.chars().skip(5).take(1).collect();
    let excluded = !sixth.is_empty() && NOT_INDEX_BOND_ETF.contains(sixth.as_str());
    if asset_class == Some(AssetClass::Bond) && !excluded {
        return TaiwanTaxClass::BondEtf;
    }
    TaiwanTaxClass::Etf
}

/// Returns the transaction tax rate of a sale of `tax_class` at `trade_ms`;
/// `day_trade` selects the same-day round-trip rate where in force.
pub fn taiwan_tax_rate(tax_class: TaiwanTaxClass, trade_ms: i64, day_trade: bool) -> Decimal {
    let day = taipei_date(trade_ms);
    match tax_class {
        TaiwanTaxClass::BondEtf if BOND_ETF_TAX_SUSPENSION.contains(day) => Decimal::ZERO,
        TaiwanTaxClass::BondEtf | TaiwanTaxClass::Etf => TAIWAN_ETF_TAX_RATE,
        TaiwanTaxClass::Stock if day_trade && DAY_TRADE_TAX_REDUCTION.contains(day) => {
            TAIWAN_DAY_TRADE_TAX_RATE
        }
        TaiwanTaxClass::Stock => TAIWAN_STOCK_TAX_RATE,
    }
}

/// Estimates the Taiwan brokerage fee plus transaction tax of one fill on
/// `side` for `notional` TWD of `tax_class` at `trade_ms` (`day_trade` as
/// in [`taiwan_tax_rate`]); each part is floored to whole TWD.
pub fn taiwan_fee(
    side: OrderSide,
    notional: Decimal,
    tax_class: TaiwanTaxClass,
    trade_ms: i64,
    day_trade: bool,
) -> Decimal {
    let brokerage = (notional * TAIWAN_BROKERAGE_RATE).floor();
    let tax = if side == OrderSide::Sell {
        (notional * taiwan_tax_rate(tax_class, trade_ms, day_trade)).floor()
    } else {
        Decimal::ZERO
    };
    brokerage + tax
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Converts epoch days to civil dates and formats UTC minutes.
    #[test]
    fn civil_dates() {
        assert_eq!(Date::from_epoch_days(0), Date::new(1970, 1, 1));
        assert_eq!(Date::from_epoch_days(19_723), Date::new(2024, 1, 1));
        assert_eq!(utc_minute_text(1_795_482_000_000), "2026-11-24 01:00 UTC");
        // 2026-12-31 16:00 UTC is 2027-01-01 in Taipei.
        assert_eq!(taipei_date(1_798_732_800_000), Date::new(2027, 1, 1));
    }

    /// Joins names like the Python helper.
    #[test]
    fn listing_joins() {
        assert_eq!(listing(&["A"]), "A");
        assert_eq!(listing(&["A", "B", "C"]), "A, B and C");
    }
}
