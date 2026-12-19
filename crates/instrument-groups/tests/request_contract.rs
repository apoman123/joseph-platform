// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Contract tests for the JSON surface of `src/request.rs`, `src/groups.rs`
//! and `src/instrument.rs`: every missing-field, wrong-type and validation
//! error branch of the parsers, one assertion per branch.

use joseph_instrument_groups::groups::{GroupDef, GroupRule};
use joseph_instrument_groups::instrument::{AssetClass, InstrumentInfo, MarketType};
use joseph_instrument_groups::request::{GroupRequest, resolve_group_from_json};
use joseph_instrument_groups::resolver::resolve_request;
use serde_json::{Value, json};

/// Removes `key` from the top level of `v`; panics when it is not there.
fn remove_field(v: &mut Value, key: &str) {
    assert!(
        v.as_object_mut().unwrap().remove(key).is_some(),
        "field `{key}` must exist in the fixture"
    );
}

fn base_group() -> Value {
    json!({
        "id": "crypto-top-n",
        "name": "Crypto top N",
        "description": "test",
        "rule": { "kind": "top_n_by_market_cap", "default_n": 50 }
    })
}

fn base_instrument() -> Value {
    json!({
        "id": "binance:spot:BTCUSDT",
        "venue": "binance",
        "symbol": "BTCUSDT",
        "asset_class": "CRYPTO",
        "market_type": "spot"
    })
}

fn base_request() -> Value {
    json!({
        "group": base_group(),
        "instruments": [base_instrument()],
        "market_caps": { "binance:spot:BTCUSDT": 100.0 },
        "constituents": ["binance:spot:BTCUSDT"],
        "top_n": 1,
        "resolved_at_ms": 1_766_000_000_000_i64
    })
}

#[test]
fn full_request_parses_and_resolves_end_to_end() {
    let req = GroupRequest::from_value(&base_request()).unwrap();
    assert_eq!(req.group.id, "crypto-top-n");
    assert_eq!(req.group.description, "test");
    assert_eq!(req.market_caps.as_ref().unwrap().len(), 1);
    assert_eq!(req.constituents.as_ref().unwrap().len(), 1);
    assert_eq!(
        req.constituents.as_ref().unwrap()[0],
        "binance:spot:BTCUSDT"
    );
    assert_eq!(req.top_n, Some(1));
    assert_eq!(req.resolved_at_ms, 1_766_000_000_000);

    let out = resolve_group_from_json(&base_request().to_string()).unwrap();
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["group_id"], json!("crypto-top-n"));
    assert_eq!(parsed["members"], json!(["binance:spot:BTCUSDT"]));
    assert_eq!(parsed["resolved_at_ms"], json!(1_766_000_000_000_i64));
}

#[test]
fn explicit_nulls_default_to_none() {
    let v = json!({
        "group": base_group(),
        "instruments": [],
        "market_caps": null,
        "constituents": null,
        "top_n": null,
        "resolved_at_ms": 1_i64
    });
    let req = GroupRequest::from_value(&v).unwrap();
    assert!(req.market_caps.is_none());
    assert!(req.constituents.is_none());
    assert!(req.top_n.is_none());
}

#[test]
fn instruments_field_is_required_and_must_be_an_array() {
    let mut v = base_request();
    remove_field(&mut v, "instruments");
    assert_eq!(
        GroupRequest::from_value(&v).unwrap_err(),
        "request field 'instruments' must be an array"
    );

    let mut v = base_request();
    v["instruments"] = json!({"binance:spot:BTCUSDT": 1});
    assert_eq!(
        GroupRequest::from_value(&v).unwrap_err(),
        "request field 'instruments' must be an array"
    );
}

#[test]
fn instrument_item_errors_carry_the_index() {
    let mut bad = base_instrument();
    remove_field(&mut bad, "symbol");
    let mut v = base_request();
    v["instruments"] = json!([base_instrument(), bad]);
    let err = GroupRequest::from_value(&v).unwrap_err();
    assert!(err.contains("request field 'instruments'[1']"), "{err}");
    assert!(err.contains("symbol"), "{err}");
}

#[test]
fn market_caps_must_be_an_object_of_numbers() {
    let mut v = base_request();
    v["market_caps"] = json!(["binance:spot:BTCUSDT"]);
    assert_eq!(
        GroupRequest::from_value(&v).unwrap_err(),
        "request field 'market_caps' must be an object"
    );

    let mut v = base_request();
    v["market_caps"] = json!({"binance:spot:BTCUSDT": "huge"});
    let err = GroupRequest::from_value(&v).unwrap_err();
    assert!(err.contains("'market_caps'"), "{err}");
    assert!(err.contains("must be a number"), "{err}");
}

#[test]
fn constituents_must_be_an_array_of_strings() {
    let mut v = base_request();
    v["constituents"] = json!({"nasdaq:stock:AAPL": 1});
    assert_eq!(
        GroupRequest::from_value(&v).unwrap_err(),
        "request field 'constituents' must be an array"
    );

    let mut v = base_request();
    v["constituents"] = json!(["nasdaq:stock:AAPL", 7]);
    assert_eq!(
        GroupRequest::from_value(&v).unwrap_err(),
        "request field 'constituents'[1] must be a string"
    );
}

#[test]
fn top_n_must_be_a_non_negative_integer() {
    for bad in [json!(-1), json!("3"), json!(true)] {
        let mut v = base_request();
        v["top_n"] = bad;
        assert_eq!(
            GroupRequest::from_value(&v).unwrap_err(),
            "request field 'top_n' must be a non-negative integer"
        );
    }
}

#[test]
fn resolved_at_ms_must_be_an_integer() {
    let mut v = base_request();
    v["resolved_at_ms"] = json!("1766000000000");
    let err = GroupRequest::from_value(&v).unwrap_err();
    assert!(err.contains("resolved_at_ms"), "{err}");
    assert!(err.contains("must be an integer"), "{err}");

    let mut v = base_request();
    v["resolved_at_ms"] = json!(true);
    assert!(GroupRequest::from_value(&v).is_err());
}

#[test]
fn group_def_names_missing_and_wrong_typed_fields() {
    let mut v = base_group();
    remove_field(&mut v, "id");
    assert_eq!(
        GroupDef::from_value(&v).unwrap_err(),
        "group field \"id\" must be a string"
    );

    let mut v = base_group();
    v["name"] = json!(42);
    assert_eq!(
        GroupDef::from_value(&v).unwrap_err(),
        "group field \"name\" must be a string"
    );

    let mut v = base_group();
    remove_field(&mut v, "rule");
    assert_eq!(
        GroupDef::from_value(&v).unwrap_err(),
        "group field 'rule' is required"
    );

    let mut v = base_group();
    v["description"] = json!(123);
    assert_eq!(GroupDef::from_value(&v).unwrap().description, "");
}

#[test]
fn static_ids_rule_validates_its_ids_array() {
    let rule = json!({"kind": "static_ids", "ids": "binance:spot:BTCUSDT"});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "static_ids rule requires an 'ids' array"
    );

    let rule = json!({"kind": "static_ids", "ids": ["binance:spot:BTCUSDT", 7]});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "static_ids rule 'ids'[1] must be a string"
    );
}

#[test]
fn top_n_rule_requires_a_non_negative_default() {
    let rule = json!({"kind": "top_n_by_market_cap"});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "top_n_by_market_cap rule requires a 'default_n' integer"
    );

    let rule = json!({"kind": "top_n_by_market_cap", "default_n": -5});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "top_n_by_market_cap rule requires a 'default_n' integer"
    );
}

#[test]
fn asset_class_filter_validates_each_list() {
    let rule = json!({"kind": "asset_class_filter", "asset_classes": "CRYPTO"});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "asset_class_filter rule 'asset_classes' must be an array"
    );

    let rule = json!({"kind": "asset_class_filter", "market_types": ["perp", 3]});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "asset_class_filter rule 'market_types'[1] must be a string"
    );

    let rule = json!({"kind": "asset_class_filter", "venues": null});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap(),
        GroupRule::AssetClassFilter {
            asset_classes: Vec::new(),
            market_types: Vec::new(),
            venues: Vec::new(),
        }
    );
}

#[test]
fn instrument_info_names_every_required_field() {
    for key in ["id", "venue", "symbol", "asset_class", "market_type"] {
        let mut v = base_instrument();
        remove_field(&mut v, key);
        let err = InstrumentInfo::from_value(&v).unwrap_err();
        assert_eq!(err, format!("instrument field {key:?} must be a string"));
    }

    let mut v = base_instrument();
    v["id"] = json!(42);
    assert_eq!(
        InstrumentInfo::from_value(&v).unwrap_err(),
        "instrument field \"id\" must be a string"
    );
}

#[test]
fn instrument_info_rejects_unknown_enum_values() {
    let mut v = base_instrument();
    v["asset_class"] = json!("STOCK");
    let err = InstrumentInfo::from_value(&v).unwrap_err();
    assert!(err.contains("instrument field 'asset_class'"), "{err}");
    assert!(err.contains("unknown asset class"), "{err}");

    let mut v = base_instrument();
    v["market_type"] = json!("swap");
    let err = InstrumentInfo::from_value(&v).unwrap_err();
    assert!(err.contains("instrument field 'market_type'"), "{err}");
    assert!(err.contains("unknown market type"), "{err}");
}

#[test]
fn enums_parse_every_canonical_string_and_round_trip() {
    for (text, expected) in [
        ("CRYPTO", AssetClass::Crypto),
        ("rwa", AssetClass::Rwa),
        ("Equity", AssetClass::Equity),
        ("bond", AssetClass::Bond),
        ("unknown", AssetClass::Unknown),
    ] {
        assert_eq!(text.parse::<AssetClass>().unwrap(), expected);
    }
    assert_eq!(AssetClass::Crypto.as_str(), "CRYPTO");
    assert_eq!(AssetClass::Rwa.as_str(), "RWA");
    assert_eq!(AssetClass::Equity.as_str(), "EQUITY");
    assert_eq!(AssetClass::Bond.as_str(), "BOND");
    assert_eq!(AssetClass::Unknown.as_str(), "UNKNOWN");
    for (text, expected) in [
        ("perp", MarketType::Perp),
        ("SPOT", MarketType::Spot),
        ("future", MarketType::Future),
        ("Stock", MarketType::Stock),
        ("ETF", MarketType::Etf),
        ("rate", MarketType::Rate),
    ] {
        assert_eq!(text.parse::<MarketType>().unwrap(), expected);
    }
    assert_eq!(MarketType::Perp.as_str(), "perp");
    assert_eq!(MarketType::Spot.as_str(), "spot");
    assert_eq!(MarketType::Future.as_str(), "future");
    assert_eq!(MarketType::Stock.as_str(), "stock");
    assert_eq!(MarketType::Etf.as_str(), "etf");
    assert_eq!(MarketType::Rate.as_str(), "rate");
}

#[test]
fn group_body_errors_propagate_through_the_request_layer() {
    let mut v = base_request();
    v["group"].as_object_mut().unwrap().remove("id");
    let err = GroupRequest::from_value(&v).unwrap_err();
    assert_eq!(err, "group field \"id\" must be a string");
}

#[test]
fn group_def_propagates_rule_errors() {
    let mut v = base_group();
    v["rule"] = json!({"kind": "vibes"});
    let err = GroupDef::from_value(&v).unwrap_err();
    assert!(err.contains("unknown rule kind"), "{err}");
}

#[test]
fn resolve_request_is_the_typed_convenience_entry_point() {
    let req = GroupRequest::from_value(&base_request()).unwrap();
    let resolution = resolve_request(&req).unwrap();
    assert_eq!(resolution.group_id, "crypto-top-n");
    assert_eq!(resolution.members, vec!["binance:spot:BTCUSDT".to_string()]);
    assert_eq!(resolution.resolved_at_ms, 1_766_000_000_000);
}

#[test]
fn rule_requires_a_string_kind() {
    // The `kind` discriminator is validated before the match arms: a rule
    // object without a string kind names the offending field, whichever
    // sibling fields it carries.
    let rule = json!({"ids": ["binance:spot:BTCUSDT"]});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "rule field \"kind\" must be a string"
    );

    let rule = json!({"kind": 42});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "rule field \"kind\" must be a string"
    );
}

#[test]
fn asset_class_filter_venues_list_is_validated_too() {
    // Every filter list goes through the same string validator: a non-array
    // `venues` or a non-string item names the offending field and index.
    let rule = json!({"kind": "asset_class_filter", "venues": {"twse": 1}});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "asset_class_filter rule 'venues' must be an array"
    );

    let rule = json!({"kind": "asset_class_filter", "venues": ["twse", 5]});
    assert_eq!(
        GroupRule::from_value(&rule).unwrap_err(),
        "asset_class_filter rule 'venues'[1] must be a string"
    );
}
