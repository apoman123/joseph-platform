// SPDX-License-Identifier: AGPL-3.0-only
//! Port of `system-tests/tests/test_demo_stock_system.py`: the DEMO stock
//! `mock:stock:ACME` (XNYS calendar).
//!
//! Every query uses a fixed, past window or `to_ms`, so the synthetic data
//! (a pure function of instrument and time) is identical on every run. Bar
//! boundaries are checked against the engine's own sessions endpoint.

use joseph_system_tests::clock::{HOUR_MS, ny_day_ms, ny_ms};
use joseph_system_tests::values::decimal;
use joseph_system_tests::{ACME, Api, MOCK_BTC, Session, session};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::support::{instrument_ids, q, run_scan};

/// Fri 13 .. Fri 20 Nov 2026 (six sessions around a weekend).
fn window() -> (i64, i64) {
    (ny_day_ms(2026, 11, 13), ny_day_ms(2026, 11, 21))
}

/// An in-session evaluation time for volume-delta snapshots.
fn flow_at() -> i64 {
    ny_ms(2026, 11, 18, 14, 0)
}

/// Returns `(open_ms, close_ms)` of every XNYS session in [`window`].
fn window_sessions(s: &Session) -> Vec<(i64, i64)> {
    let (from, to) = window();
    let body = s
        .market()
        .get(
            "/v1/calendars/XNYS/sessions",
            &[("from_ms", from.to_string()), ("to_ms", to.to_string())],
        )
        .expect_json(&[200]);
    s.validate("market.schema.json", "SessionList", &body);
    body["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|session| {
            (
                session["open_ms"].as_i64().expect("open_ms"),
                session["close_ms"].as_i64().expect("close_ms"),
            )
        })
        .collect()
}

/// Fetches and validates the ACME candles of [`window`] at `tf`.
fn candles(s: &Session, tf: &str) -> Value {
    let (from, to) = window();
    let body = s
        .market()
        .get(
            "/v1/candles",
            &[
                ("instrument_id", ACME.to_owned()),
                ("tf", tf.to_owned()),
                ("from_ms", from.to_string()),
                ("to_ms", to.to_string()),
            ],
        )
        .expect_json(&[200]);
    s.validate("market.schema.json", "CandleBatch", &body);
    body
}

/// Returns `start_ms` and `end_ms` of `candle`.
fn span(candle: &Value) -> (i64, i64) {
    (
        candle["start_ms"].as_i64().expect("start_ms"),
        candle["end_ms"].as_i64().expect("end_ms"),
    )
}

/// Checks that ACME is an XNYS equity without funding, leverage or TWSE rules.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_acme_instrument_contract_fields() {
    let Some(s) = session() else { return };
    let market = s.market();
    let body = market
        .get("/v1/instruments", &q(&[("q", "ACME")]))
        .expect_json(&[200]);
    s.validate("market.schema.json", "InstrumentList", &body);
    let acme = body["instruments"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|i| i["instrument_id"] == ACME)
        .unwrap_or_else(|| panic!("no {ACME} in {body}"));
    assert_eq!(acme["calendar"], "XNYS");
    assert_eq!(acme["asset_class"], "EQUITY");
    assert_eq!(acme["listing_exchange"], "DEMO");
    assert_eq!(acme["key"]["market_type"], "stock");
    assert_eq!(acme["key"]["quote"], "USD");
    assert_eq!(acme["status"], "TRADING");
    assert_eq!(
        (&acme["tick_size"], &acme["lot_size"]),
        (&json!("0.01"), &json!("1"))
    );
    assert!(acme["funding_interval_hours"].is_null());
    assert!(acme["max_leverage"].is_null());
    assert_eq!(acme["tick_ladder"], json!([]));
    assert!(acme["price_limit_pct"].is_null());
    assert!(acme["board_lot"].is_null());
    let btc = market
        .get("/v1/instruments", &q(&[("q", "BTC")]))
        .expect_json(&[200]);
    let perp = btc["instruments"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|i| i["instrument_id"] == MOCK_BTC)
        .unwrap_or_else(|| panic!("no {MOCK_BTC} in {btc}"));
    let calendar = perp.get("calendar").cloned().unwrap_or(json!("24x7"));
    assert_eq!(calendar, "24x7");
}

/// Checks that 1h bars open at 09:30 ET, stay inside sessions and skip weekends.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_acme_hourly_bars_follow_xnys_sessions() {
    let Some(s) = session() else { return };
    let sessions = window_sessions(&s);
    assert_eq!(sessions.len(), 6, "{sessions:?}");
    let body = candles(&s, "1h");
    assert_eq!(body["gaps"], json!([]));
    assert_eq!(body["complete"], true);
    let candles = body["candles"].as_array().expect("candles");
    for candle in candles {
        let (start, end) = span(candle);
        let home: Vec<_> = sessions
            .iter()
            .filter(|(open, close)| *open <= start && start < *close)
            .collect();
        assert_eq!(home.len(), 1, "bar outside sessions: {start}");
        let (open, close) = *home[0];
        assert_eq!((start - open) % HOUR_MS, 0);
        assert!(end <= close);
        assert_eq!(candle["is_final"], true);
        assert_eq!(candle["feed_state"], "DEMO");
    }
    for (open, close) in &sessions {
        let bars: Vec<(i64, i64)> = candles
            .iter()
            .map(span)
            .filter(|(start, _)| open <= start && start < close)
            .collect();
        // 09:30, 10:30 ... 15:30; the last bar is cut at the 16:00 close.
        assert_eq!(bars.len(), 7, "{bars:?}");
        assert_eq!(bars[0].0, *open);
        let last = bars[bars.len() - 1];
        assert_eq!(last.1, *close);
        assert_eq!(last.1 - last.0, HOUR_MS / 2);
    }
    assert_eq!(candles.len(), 42);
    assert_eq!(span(&candles[0]).0, ny_ms(2026, 11, 13, 9, 30));
    let friday_close = ny_ms(2026, 11, 13, 16, 0);
    let monday_open = ny_ms(2026, 11, 16, 9, 30);
    assert!(
        !candles
            .iter()
            .map(span)
            .any(|(start, _)| friday_close <= start && start < monday_open)
    );
}

/// Checks that every ACME bar carries classified (not taker-flag) buy volume.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_acme_buy_volume_is_classified() {
    let Some(s) = session() else { return };
    let body = candles(&s, "1h");
    let candles = body["candles"].as_array().expect("candles");
    assert!(!candles.is_empty());
    for candle in candles {
        assert_eq!(candle["taker_buy_method"], "classified", "{candle}");
        let buy = decimal(&candle["taker_buy_base_volume"]);
        assert!(
            buy >= Decimal::ZERO && buy <= decimal(&candle["base_volume"]),
            "{candle}"
        );
    }
}

/// Checks that a 1d ACME bar spans exactly one session, open to close.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_acme_daily_bars_are_sessions() {
    let Some(s) = session() else { return };
    let sessions = window_sessions(&s);
    let body = candles(&s, "1d");
    assert_eq!(body["gaps"], json!([]));
    let spans: Vec<(i64, i64)> = body["candles"]
        .as_array()
        .into_iter()
        .flatten()
        .map(span)
        .collect();
    assert_eq!(spans, sessions);
}

/// Checks that the ACME snapshot has no funding or OI and the DEMO venue lists stocks.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_acme_snapshot_has_no_funding_or_open_interest() {
    let Some(s) = session() else { return };
    let market = s.market();
    let snap = market
        .get("/v1/market/snapshot", &q(&[("instrument_id", ACME)]))
        .expect_json(&[200]);
    s.validate("market.schema.json", "MarketSnapshot", &snap);
    assert!(snap["funding"].is_null());
    assert!(snap["open_interest"].is_null());
    assert_eq!(snap["feed_state"], "DEMO");
    assert!(!snap["last"].is_null());
    let book = market
        .get(
            "/v1/market/orderbook",
            &q(&[("instrument_id", ACME), ("depth", "5")]),
        )
        .expect_json(&[200]);
    s.validate("market.schema.json", "OrderBook", &book);
    let venues = market.get("/v1/venues", &[]).expect_json(&[200]);
    s.validate("market.schema.json", "VenueStatusList", &venues);
    let mock = venues["venues"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| &v["capabilities"])
        .find(|c| c["venue"] == "mock")
        .unwrap_or_else(|| panic!("no mock venue in {venues}"));
    assert!(
        mock["market_types"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|t| t == "stock"),
        "{mock}"
    );
    assert_eq!(mock["market_data"]["classified_delta"], true);
}

/// Runs the volume delta built-in on `instrument` at `tf` and returns its
/// method table's method and coverage cells.
fn delta_method(market: &Api, instrument: &str, tf: &str) -> Vec<String> {
    let body = market
        .post(
            "/v1/scripts/builtin:volume_delta/run",
            &json!({
                "instrument_id": instrument,
                "tf": tf,
                "to_ms": flow_at(),
                "limit": 50,
            }),
        )
        .expect_json(&[200]);
    let tables: Vec<&Value> = body["visuals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|visual| visual["kind"] == "table")
        .collect();
    assert_eq!(tables.len(), 1, "{body}");
    tables[0]["data"]["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| match &row[1] {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        })
        .collect()
}

/// Checks that ACME volume delta uses trade classification and the perp taker volume.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_volume_delta_on_acme_is_trade_classification() {
    let Some(s) = session() else { return };
    let market = s.market();
    for tf in ["5m", "1h"] {
        assert_eq!(
            delta_method(&market, ACME, tf),
            ["Classified trades", "100%"]
        );
    }
    assert_eq!(
        delta_method(&market, MOCK_BTC, "5m"),
        ["Taker buy volume", "100%"]
    );
}

/// Checks that ACME qualifies without the open-interest and funding gates:
/// the Liquidity qualification filter applies the US equity set to the DEMO
/// stock, while the perpetuals still need both.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_acme_is_screened_with_listed_security_thresholds() {
    let Some(s) = session() else { return };
    let job = run_scan(
        &s.market(),
        "mock",
        None,
        json!([{"script_id": "builtin:liquidity-qualification"}]),
    );
    let matched = instrument_ids(&job["matches"]);
    for id in [ACME, MOCK_BTC] {
        assert!(matched.iter().any(|m| m == id), "{id} not in {matched:?}");
    }
    assert!(
        !instrument_ids(&job["unavailable"])
            .iter()
            .any(|id| id == ACME),
        "{job}"
    );
}
