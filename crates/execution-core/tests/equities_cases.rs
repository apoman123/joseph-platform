// SPDX-License-Identifier: AGPL-3.0-only
//! Securities rules: routing, ticks, daily limits, lots, sessions, fees.
//!
//! Port of the Python `tests/unit/test_equities_domain.py`.

mod common;

use common::{
    AAPL, BTC, GLOBALWAFERS, GOVT, SPY, TSMC, UST10Y, at, d, taipei, tpex, tpex_with, twse,
    twse_with, us, xtai_sessions, ymd,
};
use joseph_execution_core::domain::accounts::{
    TradingCapabilities, paper_account_id, paper_currency,
};
use joseph_execution_core::domain::equities::{
    self, BOND_ETF_TAX_SUSPENSION, Date, LotKind, TaiwanTaxClass,
};
use joseph_execution_core::domain::market::InstrumentMeta;
use joseph_execution_core::enums::{
    AssetClass, InstrumentStatus, OrderSide, TimeInForce, TradingStatus,
};
use rust_decimal::Decimal;

/// Returns Monday 2026-11-23 as an epoch day.
fn monday() -> i64 {
    ymd(2026, 11, 23)
}

/// Lets accounts trade only the venues their broker or currency serves
/// (`test_route_matrix`, one row per parametrized case).
#[test]
fn route_matrix() {
    let cases: [(&str, bool, &str, &str, bool); 29] = [
        ("binance", false, "USD", "binance:perp:BTCUSDT", true),
        ("binance", false, "USD", "bitget:perp:BTCUSDT", false),
        ("hyperliquid", false, "USD", "hyperliquid:perp:BTC", true),
        ("ibkr", false, "USD", "nasdaq:stock:AAPL", true),
        ("ibkr", false, "USD", "nyse:etf:SPY", true),
        ("ibkr", false, "USD", "cboe:etf:GOVT", true),
        ("ibkr", false, "USD", "twse:stock:2330", false),
        ("sinopac", false, "TWD", "twse:stock:2330", true),
        ("sinopac", false, "TWD", "tpex:stock:6488", true),
        ("sinopac", false, "TWD", "tpex:etf:00679B", true),
        ("sinopac", false, "TWD", "nasdaq:stock:AAPL", false),
        ("cathay", false, "TWD", "twse:etf:0050", true),
        ("cathay", false, "TWD", "tpex:etf:00937B", true),
        ("cathay", false, "TWD", "nyse:stock:IBM", false),
        ("sinopac", false, "TWD", "cboe:etf:GOVT", false),
        ("ibkr", false, "USD", "tpex:stock:6488", false),
        ("mock", true, "USD", "mock:perp:BTCUSD", true),
        ("mock", true, "USD", "binance:perp:BTCUSDT", true),
        ("mock", true, "USD", "nasdaq:stock:AAPL", true),
        ("mock", true, "USD", "cboe:etf:GOVT", true),
        ("mock", true, "TWD", "cboe:etf:GOVT", false),
        ("mock", true, "USD", "twse:stock:2330", false),
        ("mock", true, "TWD", "twse:stock:2330", true),
        ("mock", true, "TWD", "tpex:etf:00679B", true),
        ("mock", true, "USD", "tpex:stock:6488", false),
        ("mock", true, "TWD", "mock:perp:BTCUSD", false),
        ("mock", true, "TWD", "nasdaq:stock:AAPL", false),
        ("ibkr", false, "USD", "treasury:rate:UST10Y", false),
        ("mock", true, "USD", "treasury:rate:UST10Y", false),
    ];
    for (venue, paper, currency, instrument, allowed) in cases {
        let verdict = equities::route(venue, paper, currency, instrument);
        assert_eq!(
            verdict.allowed, allowed,
            "{venue} {paper} {currency} {instrument}: {}",
            verdict.message
        );
        assert!(!verdict.message.is_empty());
    }
}

/// Explains the broker's exchanges and rate series in routing messages.
#[test]
fn route_messages_name_the_rule() {
    let ib = equities::route("ibkr", false, "USD", TSMC);
    assert!(
        ib.message.contains("Nasdaq, NYSE and Cboe BZX listings"),
        "{}",
        ib.message
    );
    let rate = equities::route("ibkr", false, "USD", UST10Y);
    assert!(rate.message.contains("rate series"), "{}", rate.message);
    let paper = equities::route("mock", true, "USD", TSMC);
    assert!(
        paper.message.contains("TWD paper account"),
        "{}",
        paper.message
    );
    let sinopac = equities::route("sinopac", false, "TWD", AAPL);
    assert!(
        sinopac.message.contains("TWSE and TPEx listings"),
        "{}",
        sinopac.message
    );
    let tpex = equities::route("cathay", false, "TWD", GLOBALWAFERS);
    assert!(tpex.allowed && tpex.message.contains("TPEx via Cathay Securities"));
    let cboe = equities::route("ibkr", false, "USD", GOVT);
    assert!(cboe.allowed && cboe.message.contains("Cboe BZX via Interactive"));
    let usd = equities::route("mock", true, "TWD", GOVT);
    assert!(
        usd.message.contains("Cboe BZX listings settle in USD"),
        "{}",
        usd.message
    );
}

/// Parses instrument ids leniently and classifies securities and rates.
#[test]
fn instrument_helpers() {
    let parsed = equities::parse_instrument_id("twse:stock:2330");
    assert_eq!(
        (
            parsed.venue.as_str(),
            parsed.market_type.as_str(),
            parsed.symbol.as_str()
        ),
        ("twse", "stock", "2330")
    );
    assert_eq!(equities::parse_instrument_id("junk").market_type, "");
    assert!(equities::is_security(SPY));
    assert!(!equities::is_security("binance:perp:BTCUSDT"));
    assert!(equities::is_rate("treasury:rate:UST10Y"));
    assert!(equities::is_rate("mock:rate:X"));
    assert!(equities::is_broker("sinopac") && !equities::is_broker("mexc"));
    assert_eq!(equities::instrument_currency(TSMC, None), "TWD");
    assert_eq!(equities::instrument_currency(AAPL, Some("USD")), "USD");
    assert_eq!(equities::instrument_currency("mock:stock:X", None), "USD");
}

/// Shares the stock tick ladder between TWSE and TPEx at each price
/// (`test_twse_tick_ladder`, one row per parametrized case).
#[test]
fn twse_tick_ladder() {
    let cases = [
        ("9.99", "0.01"),
        ("10", "0.05"),
        ("49.95", "0.05"),
        ("50", "0.1"),
        ("100", "0.5"),
        ("499.5", "0.5"),
        ("500", "1"),
        ("999", "1"),
        ("1000", "5"),
    ];
    for (price, tick) in cases {
        assert_eq!(twse().tick_for(d(price)), d(tick), "{price}");
        assert_eq!(tpex().tick_for(d(price)), d(tick), "{price}");
    }
}

/// Ticks TPEx ETFs at 0.01 below 50 TWD and 0.05 from 50
/// (`test_tpex_etf_tick_ladder`, one row per parametrized case).
#[test]
fn tpex_etf_tick_ladder() {
    let etf = tpex_with("00791B", true, true, AssetClass::Equity);
    for (price, tick) in [("49.99", "0.01"), ("50", "0.05"), ("57.75", "0.05")] {
        assert_eq!(etf.tick_for(d(price)), d(tick), "{price}");
    }
}

/// Checks and rounds prices on the rung they fall in.
#[test]
fn ticks_and_rounding() {
    let tsmc = twse();
    assert!(equities::on_tick(d("600"), &tsmc));
    assert!(!equities::on_tick(d("600.5"), &tsmc));
    assert!(equities::on_tick(d("100.5"), &tsmc));
    assert!(!equities::on_tick(d("100.1"), &tsmc));
    assert_eq!(
        equities::round_to_tick(d("600.4"), &tsmc).unwrap(),
        d("600")
    );
    assert_eq!(
        equities::round_to_tick(d("99.97"), &tsmc).unwrap(),
        d("100")
    );
    let etf = twse_with("0050", true, AssetClass::Equity);
    assert_eq!(etf.tick_for(d("150")), d("0.05"));
    let crypto = InstrumentMeta::new(
        BTC,
        "mock",
        d("0.1"),
        d("0.001"),
        d("0.001"),
        InstrumentStatus::Trading,
    );
    assert_eq!(crypto.tick_for(d("95000")), d("0.1"));
    assert!(crypto.continuous() && crypto.market_type() == "perp");
    assert!(!tsmc.continuous() && tsmc.market_type() == "stock");
}

/// Rounds daily limits inwards to the tick at the limit price
/// (`test_twse_price_limits`, one row per parametrized case).
#[test]
fn twse_price_limits() {
    let cases = [
        ("600", "540", "660"),
        ("105", "94.5", "115.5"),
        ("9.5", "8.55", "10.45"),
        ("1000", "900", "1100"),
        ("51", "45.9", "56.1"),
        ("101", "90.9", "111"),
    ];
    for (reference, low, high) in cases {
        let limits = equities::price_limits(d(reference), &twse()).expect(reference);
        assert_eq!((limits.low, limits.high), (d(low), d(high)), "{reference}");
        assert!(limits.contains(d(reference)));
        assert_eq!(limits.clamp(d(high) + Decimal::TEN), d(high));
        assert_eq!(limits.clamp(Decimal::ZERO), d(low));
    }
}

/// Matches TPEx's published next-session limit prices.
#[test]
fn tpex_price_limits_match_published_limit_prices() {
    // tpex_mainboard_quotes 2026-11-20: 6488 close 441.50 -> 397.50-485.50,
    // 3105 381.00 -> 343.00-419.00; ETF 00888 24.31 -> 21.88-26.74.
    for (code, reference, low, high) in [
        ("6488", "441.5", "397.5", "485.5"),
        ("3105", "381", "343", "419"),
    ] {
        let meta = tpex_with(code, false, true, AssetClass::Equity);
        let limits = equities::price_limits(d(reference), &meta).expect(code);
        assert_eq!((limits.low, limits.high), (d(low), d(high)), "{code}");
    }
    let etf = equities::price_limits(
        d("24.31"),
        &tpex_with("00888", true, true, AssetClass::Equity),
    )
    .expect("the ETF has a daily limit");
    assert_eq!((etf.low, etf.high), (d("21.88"), d("26.74")));
    let bond = tpex_with("00679B", true, false, AssetClass::Equity);
    assert_eq!(equities::price_limits(d("26.15"), &bond), None);
}

/// Gives no band without a daily-limit percentage or a reference.
#[test]
fn no_limits_without_percentage() {
    assert_eq!(equities::price_limits(d("100"), &us()), None);
    assert_eq!(equities::price_limits(Decimal::ZERO, &twse()), None);
}

/// Classifies quantities as board lots, odd lots or invalid mixes
/// (`test_lot_kind`, one row per parametrized case).
#[test]
fn lot_kind() {
    let cases = [
        ("1000", Some("1000"), LotKind::Board),
        ("3000", Some("1000"), LotKind::Board),
        ("1", Some("1000"), LotKind::Odd),
        ("999", Some("1000"), LotKind::Odd),
        ("1500", Some("1000"), LotKind::Mixed),
        ("7", None, LotKind::Board),
    ];
    for (quantity, lot, kind) in cases {
        assert_eq!(
            equities::lot_kind(d(quantity), lot.map(d)),
            kind,
            "{quantity}"
        );
    }
}

/// Reports open or closed, the next open and the DAY expiry.
#[test]
fn session_state_and_day_expiry() {
    let sessions = xtai_sessions(monday(), 7);
    let before = taipei(monday(), 8, 0);
    let during = taipei(monday(), 10, 0);
    let after = taipei(monday(), 14, 0);
    let state = equities::session_state(&sessions, during);
    assert!(state.open && state.current.as_ref() == Some(&sessions[0]));
    let closed = equities::session_state(&sessions, after);
    assert!(!closed.open && closed.next_session.as_ref() == Some(&sessions[1]));
    assert_eq!(
        equities::session_state(&sessions, before)
            .next_session
            .as_ref(),
        Some(&sessions[0])
    );
    assert_eq!(
        equities::day_order_expiry(&sessions, during),
        Some(sessions[0].close_ms)
    );
    assert_eq!(
        equities::day_order_expiry(&sessions, after),
        Some(sessions[1].close_ms)
    );
    assert_eq!(equities::day_order_expiry(&[], after), None);
    assert!(sessions[0].contains(during) && !sessions[0].contains(after));
}

/// Counts T+2 in trading days and falls back to weekdays without sessions.
#[test]
fn settlement_counts_trading_days() {
    let sessions = xtai_sessions(monday(), 14);
    let thursday = monday() + 3;
    let trade = taipei(thursday, 10, 0);
    let next_monday = monday() + 7;
    assert_eq!(
        equities::settlement_ms(&sessions, trade, 2),
        Some(taipei(next_monday, 9, 0))
    );
    assert_eq!(
        equities::settlement_ms(&sessions, taipei(monday(), 1, 0), 2),
        None
    );
    assert_eq!(equities::settlement_ms(&sessions[..2], trade, 2), None);
    let friday_noon = taipei(monday() + 4, 12, 0);
    let monday_noon = taipei(monday() + 7, 12, 0);
    assert_eq!(
        equities::fallback_settlement_ms(friday_noon, 1),
        monday_noon
    );
}

/// Charges brokerage on every fill and the sale tax on sells only.
#[test]
fn taiwan_fees() {
    assert!(equities::is_taiwan("twse") && equities::is_taiwan("tpex"));
    assert!(!equities::is_taiwan("nasdaq"));
    let now = taipei(monday(), 10, 0);
    let stock = TaiwanTaxClass::Stock;
    let buy = equities::taiwan_fee(OrderSide::Buy, d("600000"), stock, now, false);
    assert_eq!(buy, d("855"));
    let sell = equities::taiwan_fee(OrderSide::Sell, d("600000"), stock, now, false);
    assert_eq!(sell, d("2655"));
    let etf = equities::taiwan_fee(
        OrderSide::Sell,
        d("150000"),
        TaiwanTaxClass::Etf,
        now,
        false,
    );
    assert_eq!(etf, d("363"));
    let bond = equities::taiwan_fee(
        OrderSide::Sell,
        d("150000"),
        TaiwanTaxClass::BondEtf,
        now,
        false,
    );
    assert_eq!(bond, d("213"));
}

/// Treats BOND ETFs as bond ETFs except leveraged, inverse and active
/// funds (`test_taiwan_tax_classes`, one row per parametrized case).
#[test]
fn taiwan_tax_classes() {
    use AssetClass::{Bond, Equity};
    let cases = [
        ("twse:stock:2330", Some(Equity), TaiwanTaxClass::Stock),
        ("tpex:stock:6488", None, TaiwanTaxClass::Stock),
        ("twse:etf:0050", Some(Equity), TaiwanTaxClass::Etf),
        ("tpex:etf:00679B", Some(Bond), TaiwanTaxClass::BondEtf),
        ("twse:etf:00865B", Some(Bond), TaiwanTaxClass::BondEtf),
        ("tpex:etf:00679B", None, TaiwanTaxClass::Etf),
        (
            "tpex:etf:00679B",
            Some(AssetClass::Unknown),
            TaiwanTaxClass::Etf,
        ),
        ("tpex:etf:00680L", Some(Bond), TaiwanTaxClass::Etf),
        ("tpex:etf:00681R", Some(Bond), TaiwanTaxClass::Etf),
        ("tpex:etf:00980D", Some(Bond), TaiwanTaxClass::Etf),
    ];
    for (instrument, asset_class, expected) in cases {
        assert_eq!(
            equities::taiwan_tax_class(instrument, asset_class),
            expected,
            "{instrument} {asset_class:?}"
        );
    }
}

/// Taxes stocks 0.3%, ETFs 0.1% and bond ETFs nothing in 2026
/// (`test_taiwan_tax_rate_per_class`, one row per parametrized case).
#[test]
fn taiwan_tax_rate_per_class() {
    let now = taipei(monday(), 10, 0);
    for (tax_class, rate) in [
        (TaiwanTaxClass::Stock, "0.003"),
        (TaiwanTaxClass::Etf, "0.001"),
        (TaiwanTaxClass::BondEtf, "0"),
    ] {
        assert_eq!(
            equities::taiwan_tax_rate(tax_class, now, false),
            d(rate),
            "{tax_class:?}"
        );
    }
}

/// Suspends the bond ETF tax for Taipei trade dates 2017-2026 only
/// (`test_bond_etf_suspension_ends_after_2026_12_31`, one row per case).
#[test]
fn bond_etf_suspension_ends_after_2026_12_31() {
    let cases = [
        ((2016, 12, 30), 10, "0.001"),
        ((2017, 1, 3), 10, "0"),
        ((2026, 12, 31), 13, "0"),
        ((2026, 12, 31), 23, "0"),
        ((2027, 1, 1), 0, "0.001"),
        ((2027, 1, 4), 10, "0.001"),
    ];
    let bond = TaiwanTaxClass::BondEtf;
    for ((year, month, day), hour, rate) in cases {
        let when = taipei(ymd(year, month, day), hour, 0);
        assert_eq!(
            equities::taiwan_tax_rate(bond, when, false),
            d(rate),
            "{year}-{month}-{day} {hour}h"
        );
        let sale = equities::taiwan_fee(OrderSide::Sell, d("100000"), bond, when, false);
        assert_eq!(sale, d("142") + d("100000") * d(rate));
    }
}

/// Follows the Taipei date, not the UTC date, for the suspension.
#[test]
fn suspension_follows_the_taipei_date_not_utc() {
    let bond = TaiwanTaxClass::BondEtf;
    let late_utc = at(ymd(2026, 12, 31), 16, 30, 0);
    assert_eq!(equities::taipei_date(late_utc), Date::new(2027, 1, 1));
    assert_eq!(equities::taiwan_tax_rate(bond, late_utc, false), d("0.001"));
    assert!(BOND_ETF_TAX_SUSPENSION.contains(Date::new(2026, 12, 31)));
    assert!(!BOND_ETF_TAX_SUSPENSION.contains(Date::new(2027, 1, 1)));
}

/// Taxes same-day round trips in shares 0.15% through 2027-12-31
/// (`test_day_trade_rate_applies_to_stocks_until_2027_12_31`, one row per
/// case).
#[test]
fn day_trade_rate_applies_to_stocks_until_2027_12_31() {
    let cases = [
        (monday(), TaiwanTaxClass::Stock, "0.0015"),
        (ymd(2027, 12, 31), TaiwanTaxClass::Stock, "0.0015"),
        (ymd(2028, 1, 3), TaiwanTaxClass::Stock, "0.003"),
        (monday(), TaiwanTaxClass::Etf, "0.001"),
        (monday(), TaiwanTaxClass::BondEtf, "0"),
    ];
    for (day, tax_class, rate) in cases {
        let when = taipei(day, 10, 0);
        assert_eq!(
            equities::taiwan_tax_rate(tax_class, when, true),
            d(rate),
            "{day} {tax_class:?}"
        );
        let fee = equities::taiwan_fee(OrderSide::Sell, d("600000"), tax_class, when, true);
        assert_eq!(fee, d("855") + d("600000") * d(rate));
    }
}

/// Encodes the currency in paper account ids without collisions.
#[test]
fn paper_account_ids() {
    assert_eq!(paper_account_id("t1", "USD"), "acct-paper-t1");
    let twd = paper_account_id("t1", "TWD");
    assert_eq!(twd, "acct-twd-paper-t1");
    assert_eq!(paper_currency(&twd).as_deref(), Some("TWD"));
    assert_eq!(paper_currency("acct-paper-t1").as_deref(), Some("USD"));
    assert_eq!(paper_currency("acct-paper-x-twd").as_deref(), Some("USD"));
}

/// Gives no currency for ids not made by `paper_account_id` (Python
/// raises `ValueError`; Rust returns `None`)
/// (`test_paper_currency_refuses_ids_that_are_not_paper_ids`, one row per
/// case).
#[test]
fn paper_currency_refuses_ids_that_are_not_paper_ids() {
    for account_id in [
        "acct-xyz",
        "acct-binance-60e50eb275ec",
        "acct-live-a",
        "a",
        "acct-paper-",
        "acct-t-w-d-paper-t1",
        "user-twd-paper-t1",
    ] {
        assert_eq!(paper_currency(account_id), None, "{account_id}");
    }
}

/// Serializes the broker capability flags in the contract form.
#[test]
fn capabilities_serialize_new_fields() {
    let mut caps = TradingCapabilities::full("ibkr", TradingStatus::Available);
    caps.order_types = Vec::new();
    caps.time_in_force = vec![TimeInForce::Day];
    caps.native_reduce_only = false;
    caps.margin_modes = Vec::new();
    caps.tradable_venues = vec!["nasdaq".into()];
    caps.outside_rth = true;
    caps.currencies = vec!["USD".into()];
    let body = caps.to_contract();
    assert_eq!(body["time_in_force"], serde_json::json!(["DAY"]));
    assert_eq!(body["tradable_venues"], serde_json::json!(["nasdaq"]));
    assert_eq!(body["outside_rth"], true);
    assert_eq!(body["odd_lot"], false);
    let simulated = TradingCapabilities {
        simulation: true,
        ..caps
    };
    assert_eq!(simulated.to_contract()["simulation"], true);
}
