// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Contract tests for the [`MultiRequest`] JSON surface: every missing-field,
//! wrong-type and validation error branch of the parser in `src/request.rs`,
//! one assertion per branch, mirroring the happy-path fixtures in
//! `bundle_contract.rs`.

use joseph_backtest_multi::request::{Direction, InstrumentRun, MultiRequest, TradeRecord};
use serde_json::{Value, json};

/// Removes `key` from the top level of `v`; panics when it is not there.
fn remove_field(v: &mut Value, key: &str) {
    assert!(
        v.as_object_mut().unwrap().remove(key).is_some(),
        "field `{key}` must exist in the fixture"
    );
}

fn valid_trade() -> Value {
    json!({
        "entry_time_ms": 1_000,
        "exit_time_ms": 2_000,
        "direction": "long",
        "quantity": 0.5,
        "entry_price": 100.0,
        "exit_price": 110.0,
        "pnl": 5.0,
        "exit_reason": "signal",
        "open": false
    })
}

fn valid_instrument() -> Value {
    json!({
        "instrument_id": "binance:spot:BTCUSDT",
        "venue": "binance",
        "asset_class": "CRYPTO",
        "market_type": "spot",
        "initial_equity": 10_000.0,
        "equity_curve": [[1_000, 10_000.0], [2_000, 10_100.5]],
        "trades": [valid_trade()]
    })
}

fn valid_request() -> Value {
    json!({
        "from_ms": 0,
        "to_ms": 86_400_000,
        "periods_per_year": 252.0,
        "rf": 0.05,
        "account_currency": "USD",
        "instruments": [valid_instrument()]
    })
}

#[test]
fn direction_parses_both_tokens_case_insensitively() {
    assert_eq!(Direction::parse("long").unwrap(), Direction::Long);
    assert_eq!(Direction::parse("SHORT").unwrap(), Direction::Short);
    assert_eq!(Direction::Long.sign(), 1.0);
    assert_eq!(Direction::Short.sign(), -1.0);
}

#[test]
fn direction_parse_rejects_unknown_token() {
    let err = Direction::parse("sideways").unwrap_err();
    assert_eq!(err, "unknown direction `sideways`");
}

#[test]
fn multi_request_parses_the_full_contract() {
    let req = MultiRequest::from_json(&valid_request().to_string()).unwrap();
    assert_eq!(req.from_ms, 0);
    assert_eq!(req.to_ms, 86_400_000);
    assert_eq!(req.periods_per_year, 252.0);
    assert_eq!(req.rf, 0.05);
    assert_eq!(req.account_currency, "USD");
    assert_eq!(req.len(), 1);
    assert!(!req.is_empty());

    let instrument = &req.instruments[0];
    assert_eq!(instrument.instrument_id, "binance:spot:BTCUSDT");
    assert_eq!(instrument.venue, "binance");
    assert_eq!(instrument.asset_class, "CRYPTO");
    assert_eq!(instrument.market_type, "spot");
    assert_eq!(instrument.initial_equity, 10_000.0);
    assert_eq!(
        instrument.equity_curve,
        vec![(1_000, 10_000.0), (2_000, 10_100.5)]
    );
    assert_eq!(instrument.trades.len(), 1);

    let trade = &instrument.trades[0];
    assert_eq!(trade.entry_time_ms, 1_000);
    assert_eq!(trade.exit_time_ms, Some(2_000));
    assert_eq!(trade.direction, Direction::Long);
    assert_eq!(trade.quantity, 0.5);
    assert_eq!(trade.entry_price, 100.0);
    assert_eq!(trade.exit_price, Some(110.0));
    assert_eq!(trade.pnl, 5.0);
    assert_eq!(trade.exit_reason, "signal");
    assert!(!trade.open);
}

#[test]
fn rf_defaults_to_zero_when_missing_or_not_a_number() {
    let mut v = valid_request();
    remove_field(&mut v, "rf");
    assert_eq!(MultiRequest::from_value(&v).unwrap().rf, 0.0);

    let mut v = valid_request();
    v["rf"] = json!("five percent");
    assert_eq!(MultiRequest::from_value(&v).unwrap().rf, 0.0);
}

#[test]
fn from_json_rejects_syntax_errors() {
    let err = MultiRequest::from_json("{not json").unwrap_err();
    assert!(err.contains("invalid JSON"), "{err}");
}

#[test]
fn request_must_be_a_json_object() {
    for v in [json!([]), json!(42), json!("request"), Value::Null] {
        let err = MultiRequest::from_value(&v).unwrap_err();
        assert_eq!(err, "request must be an object");
    }
}

#[test]
fn missing_request_fields_are_named() {
    for key in [
        "from_ms",
        "to_ms",
        "periods_per_year",
        "account_currency",
        "instruments",
    ] {
        let mut v = valid_request();
        remove_field(&mut v, key);
        let err = MultiRequest::from_value(&v).unwrap_err();
        assert_eq!(err, format!("request missing `{key}`"));
    }
}

#[test]
fn wrong_typed_request_fields_are_named() {
    let mut v = valid_request();
    v["from_ms"] = json!("0");
    assert_eq!(
        MultiRequest::from_value(&v).unwrap_err(),
        "from_ms must be an integer"
    );

    let mut v = valid_request();
    v["to_ms"] = json!(true);
    assert_eq!(
        MultiRequest::from_value(&v).unwrap_err(),
        "to_ms must be an integer"
    );

    let mut v = valid_request();
    v["periods_per_year"] = json!("252");
    assert_eq!(
        MultiRequest::from_value(&v).unwrap_err(),
        "periods_per_year must be a number"
    );

    let mut v = valid_request();
    v["account_currency"] = json!(840);
    assert_eq!(
        MultiRequest::from_value(&v).unwrap_err(),
        "account_currency must be a string"
    );

    let mut v = valid_request();
    v["instruments"] = json!({"binance:spot:BTCUSDT": 1});
    assert_eq!(
        MultiRequest::from_value(&v).unwrap_err(),
        "instruments must be an array"
    );
}

#[test]
fn empty_instrument_list_is_rejected() {
    let mut v = valid_request();
    v["instruments"] = json!([]);
    assert_eq!(
        MultiRequest::from_value(&v).unwrap_err(),
        "instruments must not be empty"
    );
}

#[test]
fn instrument_errors_carry_their_index() {
    let mut bad = valid_instrument();
    remove_field(&mut bad, "venue");
    let mut v = valid_request();
    v["instruments"] = json!([valid_instrument(), bad]);
    let err = MultiRequest::from_value(&v).unwrap_err();
    assert_eq!(err, "instrument 1: instrument missing `venue`");
}

#[test]
fn instrument_run_must_be_an_object() {
    let err = InstrumentRun::from_value(&json!([])).unwrap_err();
    assert_eq!(err, "instrument must be an object");
}

#[test]
fn instrument_run_missing_fields_are_named() {
    for key in [
        "equity_curve",
        "trades",
        "instrument_id",
        "venue",
        "asset_class",
        "market_type",
        "initial_equity",
    ] {
        let mut v = valid_instrument();
        remove_field(&mut v, key);
        let err = InstrumentRun::from_value(&v).unwrap_err();
        assert_eq!(err, format!("instrument missing `{key}`"));
    }
}

#[test]
fn instrument_run_wrong_types_are_named() {
    let mut v = valid_instrument();
    v["equity_curve"] = json!({"1000": 10_000.0});
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "equity_curve must be an array"
    );

    let mut v = valid_instrument();
    v["trades"] = json!("none");
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "trades must be an array"
    );

    let mut v = valid_instrument();
    v["instrument_id"] = json!(1);
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "instrument_id must be a string"
    );

    let mut v = valid_instrument();
    v["venue"] = json!(null);
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "venue must be a string"
    );

    let mut v = valid_instrument();
    v["asset_class"] = json!(true);
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "asset_class must be a string"
    );

    let mut v = valid_instrument();
    v["market_type"] = json!(["spot"]);
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "market_type must be a string"
    );

    let mut v = valid_instrument();
    v["initial_equity"] = json!("10000");
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "initial_equity must be a number"
    );
}

#[test]
fn equity_curve_points_are_validated() {
    let mut v = valid_instrument();
    v["equity_curve"] = json!([]);
    assert!(
        InstrumentRun::from_value(&v)
            .unwrap()
            .equity_curve
            .is_empty()
    );

    let mut v = valid_instrument();
    v["equity_curve"] = json!([[1_000]]);
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "equity_curve[0] must be [time_ms, equity]"
    );

    let mut v = valid_instrument();
    v["equity_curve"] = json!([[1_000, 1.0, 2.0]]);
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "equity_curve[0] must be [time_ms, equity]"
    );

    let mut v = valid_instrument();
    v["equity_curve"] = json!([1_000]);
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "equity_curve[0] must be [time_ms, equity]"
    );

    let mut v = valid_instrument();
    v["equity_curve"] = json!([["1000", 10_000.0]]);
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "equity_curve time_ms must be an integer"
    );

    let mut v = valid_instrument();
    v["equity_curve"] = json!([[1_000, "10000"]]);
    assert_eq!(
        InstrumentRun::from_value(&v).unwrap_err(),
        "equity_curve equity must be a number"
    );
}

#[test]
fn trade_errors_carry_their_index_within_the_run() {
    let mut bad_trade = valid_trade();
    remove_field(&mut bad_trade, "pnl");
    let mut v = valid_instrument();
    v["trades"] = json!([valid_trade(), bad_trade]);
    let err = InstrumentRun::from_value(&v).unwrap_err();
    assert_eq!(err, "trade 1: trade missing `pnl`");
}

#[test]
fn trade_must_be_an_object() {
    let err = TradeRecord::from_value(&json!(1)).unwrap_err();
    assert_eq!(err, "trade must be an object");
}

#[test]
fn trade_missing_fields_are_named() {
    for key in [
        "entry_time_ms",
        "direction",
        "quantity",
        "entry_price",
        "pnl",
        "exit_reason",
    ] {
        let mut v = valid_trade();
        remove_field(&mut v, key);
        let err = TradeRecord::from_value(&v).unwrap_err();
        assert_eq!(err, format!("trade missing `{key}`"));
    }
}

#[test]
fn trade_wrong_types_are_named() {
    let mut v = valid_trade();
    v["entry_time_ms"] = json!("1000");
    assert_eq!(
        TradeRecord::from_value(&v).unwrap_err(),
        "entry_time_ms must be an integer"
    );

    let mut v = valid_trade();
    v["direction"] = json!(1);
    assert_eq!(
        TradeRecord::from_value(&v).unwrap_err(),
        "direction must be a string"
    );

    let mut v = valid_trade();
    v["direction"] = json!("up");
    assert_eq!(
        TradeRecord::from_value(&v).unwrap_err(),
        "unknown direction `up`"
    );

    let mut v = valid_trade();
    v["quantity"] = json!("0.5");
    assert_eq!(
        TradeRecord::from_value(&v).unwrap_err(),
        "quantity must be a number"
    );

    let mut v = valid_trade();
    v["entry_price"] = json!(null);
    assert_eq!(
        TradeRecord::from_value(&v).unwrap_err(),
        "entry_price must be a number"
    );

    let mut v = valid_trade();
    v["pnl"] = json!(true);
    assert_eq!(
        TradeRecord::from_value(&v).unwrap_err(),
        "pnl must be a number"
    );

    let mut v = valid_trade();
    v["exit_reason"] = json!(7);
    assert_eq!(
        TradeRecord::from_value(&v).unwrap_err(),
        "exit_reason must be a string"
    );
}

#[test]
fn trade_optional_fields_default_when_absent_or_mis_typed() {
    let v = json!({
        "entry_time_ms": 1_000,
        "direction": "short",
        "quantity": 2.0,
        "entry_price": 50_000.0,
        "pnl": -12.5,
        "exit_reason": "end_of_data"
    });
    let trade = TradeRecord::from_value(&v).unwrap();
    assert_eq!(trade.direction, Direction::Short);
    assert_eq!(trade.exit_time_ms, None);
    assert_eq!(trade.exit_price, None);
    assert!(!trade.open);

    let mut v = valid_trade();
    v["exit_time_ms"] = json!("later");
    v["exit_price"] = json!("n/a");
    v["open"] = json!("yes");
    let trade = TradeRecord::from_value(&v).unwrap();
    assert_eq!(trade.exit_time_ms, None);
    assert_eq!(trade.exit_price, None);
    assert!(!trade.open);

    let mut v = valid_trade();
    v["open"] = json!(true);
    assert!(TradeRecord::from_value(&v).unwrap().open);
}
