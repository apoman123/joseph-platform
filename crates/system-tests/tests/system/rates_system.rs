// SPDX-License-Identifier: AGPL-3.0-only
//! Port of `system-tests/tests/test_rates_system.py`: Treasury rate series
//! are never tradable.
//!
//! Rejection is static validation, so it works offline although the
//! Treasury adapter is not enabled in the DEMO market engine.

use joseph_system_tests::values::text;
use joseph_system_tests::{PAPER, session};
use serde_json::json;

use crate::support::check;

/// The 10-year Treasury rate series.
const UST10Y: &str = "treasury:rate:UST10Y";

/// Checks that a strategy activation on UST10Y is refused in every mode.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_rate_series_cannot_be_activated() {
    let Some(s) = session() else { return };
    let market = s.market();
    for mode in ["ALERT_ONLY", "PAPER", "SHADOW"] {
        let body = market
            .post(
                "/v1/strategy-activations",
                &json!({
                    "script_id": "builtin:ema-trend-long",
                    "instrument_ids": [UST10Y],
                    "tf": "1d",
                    "mode": mode,
                }),
            )
            .expect_json(&[422]);
        s.validate("common.schema.json", "ErrorResponse", &body);
        assert_eq!(body["code"], "VALIDATION_FAILED");
        assert!(text(&body["message"]).contains("bond ETF"), "{body}");
    }
    let listing = market
        .get("/v1/strategy-activations", &[])
        .expect_json(&[200]);
    assert!(
        listing["activations"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|a| !a["instrument_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|id| id == UST10Y)),
        "{listing}"
    );
}

/// Checks that a built-in strategy refuses a backtest on UST10Y.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_rate_series_cannot_be_backtested() {
    let Some(s) = session() else { return };
    let response = s.market().post(
        "/v1/scripts/builtin:ema-trend-long/run",
        &json!({"instrument_id": UST10Y, "tf": "1d", "limit": 100}),
    );
    assert!(
        (400..500).contains(&response.status),
        "HTTP {}: {}",
        response.status,
        response.text
    );
    s.validate("common.schema.json", "ErrorResponse", &response.json());
}

/// Checks that a paper order preview on UST10Y fails routing as non-tradable.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_execution_engine_refuses_rate_orders() {
    let Some(s) = session() else { return };
    let body = s
        .execution()
        .post(
            "/v1/orders/preview",
            &json!({
                "account_id": PAPER,
                "instrument_id": UST10Y,
                "side": "buy",
                "position_effect": "open",
                "order_type": "limit",
                "quantity_base": "1",
                "limit_price": "4.25",
                "time_in_force": "GTC",
                "reduce_only": false,
                "leverage": "1",
                "mode": "PAPER",
                "source": "MANUAL_TICKET",
            }),
        )
        .expect_json(&[200]);
    s.validate("execution.schema.json", "OrderPreview", &body);
    assert_eq!(body["allowed"], false);
    let routing = check(&body, "routing.venue");
    assert_eq!(routing["outcome"], "FAIL");
    assert_eq!(routing["code"], "UNSUPPORTED");
    assert!(
        text(&routing["message"]).contains("not a tradable instrument"),
        "{routing}"
    );
}
