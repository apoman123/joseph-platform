// SPDX-License-Identifier: AGPL-3.0-only
//! Order preview: normalization, cost estimates and signed tokens.
//!
//! Port of the preview cases of the Python
//! `tests/unit/test_preview_platform.py` (`oms.preview` and the book walk
//! it relies on); the vault, step-up, config, logging, metrics and stream
//! hub cases of that file are platform code outside this crate.

mod common;

use common::{BTC, d};
use joseph_execution_core::domain::intents::{
    Bracket, OrderIntentRequest, StopLossSpec, TakeProfitSpec,
};
use joseph_execution_core::domain::market::{BookView, InstrumentMeta};
use joseph_execution_core::enums::{
    InstrumentStatus, IntentSource, OrderMode, OrderSide, OrderType, PositionEffect, PriceBasis,
    TimeInForce,
};
use joseph_execution_core::error::ErrorCode;
use joseph_execution_core::oms::preview::{self, FeeSchedule, PreviewSigner};
use rust_decimal::Decimal;

/// Builds the mock BTC metadata with a 0.5 tick and a 0.001 lot.
fn meta() -> InstrumentMeta {
    InstrumentMeta::new(
        BTC,
        "mock",
        d("0.5"),
        d("0.001"),
        d("0.001"),
        InstrumentStatus::Trading,
    )
}

/// Builds the default request off the lot and tick grid: a paper GTC
/// limit buy of 0.0109 BTC at 100.26 with leverage 2.
fn req() -> OrderIntentRequest {
    let mut req = OrderIntentRequest::draft(
        "a",
        BTC,
        OrderSide::Buy,
        OrderType::Limit,
        d("0.0109"),
        OrderMode::Paper,
        IntentSource::ManualTicket,
    );
    req.limit_price = Some(d("100.26"));
    req.leverage = d("2");
    req
}

/// Returns the default request changed by `edit`.
fn req_with(edit: impl FnOnce(&mut OrderIntentRequest)) -> OrderIntentRequest {
    let mut req = req();
    edit(&mut req);
    req
}

/// Turns `r` into an IOC market order without a limit price.
fn make_market(r: &mut OrderIntentRequest) {
    r.order_type = OrderType::Market;
    r.limit_price = None;
    r.time_in_force = TimeInForce::Ioc;
}

/// Floors quantities to the lot and rounds prices to the nearest tick.
#[test]
fn normalize_floors_quantity_and_rounds_prices() {
    let request = req_with(|r| {
        r.bracket = Bracket {
            stop_loss: Some(StopLossSpec {
                trigger: d("95.1"),
                basis: PriceBasis::Mark,
            }),
            take_profit: vec![TakeProfitSpec {
                trigger: d("110.3"),
                fraction: Decimal::ONE,
            }],
        };
    });
    let (normalized, warnings) = preview::normalize(&request, &meta()).unwrap();
    assert_eq!(normalized.quantity_base, d("0.010"));
    assert_eq!(normalized.limit_price, Some(d("100.5")));
    let stop = normalized.bracket.stop_loss.expect("the stop-loss is kept");
    assert_eq!(stop.trigger, d("95"));
    assert_eq!(normalized.bracket.take_profit[0].trigger, d("110.5"));
    assert_eq!(warnings.len(), 4, "{warnings:?}");
}

/// Rejects a quantity below one lot instead of rounding it up.
#[test]
fn normalize_rejects_zero_quantity() {
    let error = preview::normalize(&req_with(|r| r.quantity_base = d("0.0004")), &meta())
        .expect_err("less than a lot fails");
    assert_eq!(error.code, ErrorCode::InvalidLotSize);
}

/// Gives no average price for a zero or negative quantity, never panics.
#[test]
fn book_walk_of_nothing_fills_nothing() {
    let book = BookView {
        instrument_id: BTC.into(),
        bids: vec![(d("99"), d("1"))],
        asks: vec![(d("100"), d("1"))],
        as_of_ms: 1,
        stale: false,
    };
    for side in [OrderSide::Buy, OrderSide::Sell] {
        assert_eq!(book.walk(side, Decimal::ZERO), None, "{side}");
        assert_eq!(book.walk(side, d("-1")), None, "{side}");
        assert_eq!(book.slippage_pct(side, Decimal::ZERO), None, "{side}");
    }
    assert_eq!(book.walk(OrderSide::Buy, d("0.5")), Some(d("100")));
}

/// Walks the book, prices maker and taker fees and skips margin for
/// reduce-only orders.
#[test]
fn estimates() {
    let book = BookView {
        instrument_id: BTC.into(),
        bids: vec![(d("99"), d("1"))],
        asks: vec![(d("100"), d("0.5")), (d("102"), d("10"))],
        as_of_ms: 1,
        stale: false,
    };
    let fees = FeeSchedule::default();
    let meta = meta();
    let market_estimate = preview::estimate(
        &req_with(|r| {
            make_market(r);
            r.quantity_base = d("1");
        }),
        Some(&meta),
        None,
        Some(&book),
        &fees,
        0,
    );
    assert_eq!(market_estimate.reference_price, Some(d("101")));
    assert_eq!(market_estimate.slippage_pct, Some(d("1")));
    assert_eq!(market_estimate.fee, Some(d("101") * d("5") / d("10000")));
    let maker = preview::estimate(
        &req_with(|r| {
            r.time_in_force = TimeInForce::PostOnly;
            r.quantity_base = d("1");
            r.limit_price = Some(d("100"));
        }),
        Some(&meta),
        None,
        None,
        &fees,
        0,
    );
    assert_eq!(maker.fee, Some(d("0.02")));
    let reduce = preview::estimate(
        &req_with(|r| {
            r.reduce_only = true;
            r.position_effect = PositionEffect::Close;
            r.side = OrderSide::Sell;
            r.quantity_base = d("1");
            r.limit_price = Some(d("100"));
        }),
        Some(&meta),
        None,
        None,
        &fees,
        0,
    );
    assert_eq!(reduce.margin_required, Some(Decimal::ZERO));
    let unknown = preview::estimate(&req_with(make_market), Some(&meta), None, None, &fees, 0);
    assert_eq!(unknown.notional, None);
}

/// Binds tokens to the tenant and parameters and expires them.
#[test]
fn preview_token_binding_tamper_and_expiry() {
    let signer = PreviewSigner::new(b"secret", 1000);
    let request = req_with(|r| {
        r.quantity_base = d("0.01");
        r.limit_price = Some(d("100"));
    });
    let (token, expires) = signer.sign("t", &request, 0);
    assert_eq!(expires, 1000);
    signer.verify("t", &request, &token, 500).unwrap();
    let mut changed = request.clone();
    changed.quantity_base = d("0.02");
    for (bad_request, tenant) in [(&changed, "t"), (&request, "other")] {
        let error = signer
            .verify(tenant, bad_request, &token, 500)
            .expect_err("a changed order or tenant fails");
        assert_eq!(error.code, ErrorCode::PreviewRequired, "{tenant}");
    }
    let expired = signer
        .verify("t", &request, &token, 1001)
        .expect_err("an expired token fails");
    assert_eq!(expired.code, ErrorCode::PreviewExpired);
    assert!(signer.verify("t", &request, "garbage", 0).is_err());
}
