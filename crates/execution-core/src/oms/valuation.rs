// SPDX-License-Identifier: AGPL-3.0-only
//! Account valuation and the securities inputs of a risk evaluation.
//!
//! Ports Python `oms/valuation.py` and `oms/equity_inputs.py`.

use std::collections::BTreeMap;

use rust_decimal::Decimal;

use crate::domain::accounts::Account;
use crate::domain::equities::CashBalance;
use crate::domain::market::{InstrumentMeta, MarketQuote, TradingSession};
use crate::domain::positions::Position;
use crate::enums::OrderMode;
use crate::ports::{MarketData, PortResult, Store, TradingAdapter, VenueAccountSnapshot};

/// One UTC day in milliseconds.
const DAY_MS: i64 = 86_400_000;

/// Sessions fetched before now (finds the session of a DAY order).
pub const SESSION_LOOKBACK_MS: i64 = 5 * DAY_MS;

/// Sessions fetched after now (reaches T+n across long holidays).
pub const SESSION_LOOKAHEAD_MS: i64 = 15 * DAY_MS;

/// Equity and exposure of one account in one mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Valuation {
    /// Equity, `None` when unknown.
    pub equity: Option<Decimal>,
    /// Free margin after positions and reservations, `None` when unknown.
    pub available_margin: Option<Decimal>,
    /// Gross position notional at marks, `None` when a mark is missing.
    pub gross_notional: Option<Decimal>,
    /// Open positions of the account in this mode.
    pub positions: Vec<Position>,
    /// Mark per instrument (`None` when unavailable).
    pub marks: BTreeMap<String, Option<Decimal>>,
    /// True when a mark is missing or stale, or equity is unknown.
    pub stale: bool,
}

/// Fetches the quote of `instrument_id` from `market`, mapping failures to
/// `None`.
pub fn quote_or_none(market: &dyn MarketData, instrument_id: &str) -> Option<MarketQuote> {
    market.quote(instrument_id).ok().flatten()
}

/// Values `account` in `mode` at `now_ms` from local positions and marks
/// older than `max_quote_age_ms` counted stale.
///
/// Accounts with a starting equity (paper, shadow) are valued as starting
/// equity + realized + unrealized PnL; free margin is that less position
/// margin and active reservations. Venue accounts use the `venue` balance
/// snapshot when given and are otherwise unknown (which blocks).
///
/// # Errors
///
/// A storage failure.
pub fn value_account<S: Store>(
    store: &S,
    market: &dyn MarketData,
    account: &Account,
    mode: OrderMode,
    now_ms: i64,
    max_quote_age_ms: i64,
    venue: Option<&VenueAccountSnapshot>,
) -> PortResult<Valuation> {
    let (open_positions, realized, reserved) = store.read(|uow| {
        let open: Vec<Position> = uow
            .positions()
            .list(None, Some(&account.account_id), false)
            .into_iter()
            .filter(|p| p.mode == mode)
            .collect();
        let realized: Decimal = uow
            .positions()
            .list(None, Some(&account.account_id), true)
            .iter()
            .filter(|p| p.mode == mode)
            .map(|p| p.realized_pnl)
            .sum();
        let reserved = uow
            .reservations()
            .active_total(&account.account_id, Some(mode));
        (open, realized, reserved)
    })?;
    let mut marks = BTreeMap::new();
    let mut stale = false;
    for pos in &open_positions {
        let quote = quote_or_none(market, &pos.instrument_id);
        if quote
            .as_ref()
            .is_none_or(|q| q.age_ms(now_ms) > max_quote_age_ms)
        {
            stale = true;
        }
        marks.insert(
            pos.instrument_id.clone(),
            quote.and_then(|q| q.reference_price()),
        );
    }
    let Some(starting) = account.starting_equity else {
        let Some(venue) = venue else {
            return Ok(Valuation {
                equity: None,
                available_margin: None,
                gross_notional: None,
                positions: open_positions,
                marks,
                stale: true,
            });
        };
        return Ok(venue_valuation(
            venue,
            reserved,
            open_positions,
            marks,
            stale,
        ));
    };
    let mut unrealized = Decimal::ZERO;
    let mut gross = Some(Decimal::ZERO);
    for pos in &open_positions {
        let mark = marks.get(&pos.instrument_id).copied().flatten();
        match (pos.unrealized_pnl(mark), mark) {
            (Some(pnl), Some(mark)) => {
                unrealized += pnl;
                gross = gross.map(|g| g + pos.quantity() * mark);
            }
            _ => {
                gross = None;
                stale = true;
            }
        }
    }
    let equity = starting + realized + unrealized;
    let used: Decimal = open_positions.iter().map(Position::margin).sum();
    Ok(Valuation {
        equity: Some(equity),
        available_margin: Some(equity - used - reserved),
        gross_notional: gross,
        positions: open_positions,
        marks,
        stale,
    })
}

/// Values a venue account from its `venue` balances less the active local
/// `reserved` margin; gross notional uses `open_positions` at `marks`.
fn venue_valuation(
    venue: &VenueAccountSnapshot,
    reserved: Decimal,
    open_positions: Vec<Position>,
    marks: BTreeMap<String, Option<Decimal>>,
    mut stale: bool,
) -> Valuation {
    let mut gross = Some(Decimal::ZERO);
    for pos in &open_positions {
        match (marks.get(&pos.instrument_id).copied().flatten(), gross) {
            (Some(mark), Some(g)) => gross = Some(g + pos.quantity() * mark),
            _ => {
                gross = None;
                stale = true;
            }
        }
    }
    Valuation {
        equity: Some(venue.equity),
        available_margin: Some(venue.available_margin - reserved),
        gross_notional: gross,
        positions: open_positions,
        marks,
        stale,
    }
}

/// Securities inputs of one risk evaluation; unknown values are `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EquityInputs {
    /// Sessions around now.
    pub sessions: Option<Vec<TradingSession>>,
    /// Reference price of the daily price limits.
    pub previous_close: Option<Decimal>,
    /// Cash buying power.
    pub cash: Option<CashBalance>,
    /// Account equity for the context.
    pub equity: Option<Decimal>,
    /// Free funds for the context.
    pub available_margin: Option<Decimal>,
    /// Gross position notional for the context.
    pub gross_notional: Option<Decimal>,
}

/// Fetches the sessions of `calendar` around `now_ms` from `market`; `None`
/// when the calendar is unknown or the request fails.
pub fn sessions_around(
    market: &dyn MarketData,
    calendar: &str,
    now_ms: i64,
) -> Option<Vec<TradingSession>> {
    market
        .sessions(
            calendar,
            now_ms - SESSION_LOOKBACK_MS,
            now_ms + SESSION_LOOKAHEAD_MS,
        )
        .ok()
        .flatten()
}

/// Sums the known unrealized PnL of `val` (positions without a mark count
/// as zero).
fn unrealized(val: &Valuation) -> Decimal {
    val.positions
        .iter()
        .filter_map(|p| p.unrealized_pnl(val.marks.get(&p.instrument_id).copied().flatten()))
        .sum()
}

/// Computes gross notional of `val` from positions and marks; `None` when
/// a mark is missing.
fn gross(val: &Valuation) -> Option<Decimal> {
    let mut total = Decimal::ZERO;
    for pos in &val.positions {
        total += pos.quantity() * val.marks.get(&pos.instrument_id).copied().flatten()?;
    }
    Some(total)
}

/// Gathers the securities inputs for `account` in `mode` with `instrument`
/// and the local valuation `val` at `now_ms`, asking `adapter` for the
/// broker's cash view of LIVE accounts.
///
/// # Errors
///
/// A storage failure.
#[allow(clippy::too_many_arguments)]
pub fn gather_equity_inputs<S: Store>(
    market: &dyn MarketData,
    store: &S,
    adapter: &dyn TradingAdapter,
    account: &Account,
    mode: OrderMode,
    instrument: Option<&InstrumentMeta>,
    val: &Valuation,
    now_ms: i64,
) -> PortResult<EquityInputs> {
    let mut sessions = None;
    let mut previous = None;
    if let Some(instrument) = instrument {
        sessions = sessions_around(market, &instrument.calendar, now_ms);
        if instrument.price_limit_pct.is_some() {
            previous = market
                .previous_close(&instrument.instrument_id)
                .ok()
                .flatten();
        }
    }
    if mode != OrderMode::Live {
        // Shares are paid in cash, not in marked-to-market equity, so
        // unrealized PnL is taken back out of the free margin.
        let cash = val
            .available_margin
            .map(|free| CashBalance::local(&account.currency, free - unrealized(val)));
        return Ok(EquityInputs {
            sessions,
            previous_close: previous,
            cash,
            equity: val.equity,
            available_margin: val.available_margin,
            gross_notional: val.gross_notional,
        });
    }
    let gross_notional = gross(val);
    let Ok(snapshot) = adapter.account_snapshot(&account.account_id) else {
        return Ok(EquityInputs {
            sessions,
            previous_close: previous,
            cash: None,
            equity: None,
            available_margin: None,
            gross_notional,
        });
    };
    let reserved = store.read(|uow| {
        uow.reservations()
            .active_total(&account.account_id, Some(mode))
    })?;
    // The broker may already count some of these orders; subtracting them
    // again errs on the side of not overspending.
    let available = snapshot.available_margin - reserved;
    Ok(EquityInputs {
        sessions,
        previous_close: previous,
        cash: Some(CashBalance {
            currency: snapshot.currency.clone(),
            available,
            settled: snapshot.settled_cash,
            unsettled: snapshot.unsettled_cash,
            source: adapter.name(),
        }),
        equity: Some(snapshot.equity),
        available_margin: Some(available),
        gross_notional,
    })
}
