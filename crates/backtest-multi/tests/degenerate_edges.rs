// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Degenerate-input edges around the request contract: the non-positive
//! equity guard in `transforms::equity_to_returns`, and the zero-duration
//! trade exclusion in `exposure::exposure_report` — the docs pin "degenerate
//! intervals (`exit <= entry`) contribute nothing".

use joseph_backtest_multi::exposure::exposure_report;
use joseph_backtest_multi::request::MultiRequest;
use joseph_backtest_multi::transforms::equity_to_returns;
use serde_json::json;

#[test]
fn equity_to_returns_guards_non_positive_equity() {
    // A zero-equity bar yields a 0.0 return instead of a division, and
    // negative equity is guarded the same way.
    assert_eq!(
        equity_to_returns(&[(0, 100.0), (1, 0.0), (2, 50.0)]),
        vec![-1.0, 0.0]
    );
    assert_eq!(equity_to_returns(&[(0, -5.0), (1, 10.0)]), vec![0.0]);
}

fn request_with_exit(exit_time_ms: i64) -> MultiRequest {
    let v = json!({
        "from_ms": 0,
        "to_ms": 1_000,
        "periods_per_year": 252.0,
        "account_currency": "USD",
        "instruments": [{
            "instrument_id": "binance:spot:BTCUSDT",
            "venue": "binance",
            "asset_class": "CRYPTO",
            "market_type": "spot",
            "initial_equity": 10_000.0,
            "equity_curve": [[0, 10_000.0]],
            "trades": [{
                "entry_time_ms": 500,
                "exit_time_ms": exit_time_ms,
                "direction": "long",
                "quantity": 1.0,
                "entry_price": 100.0,
                "exit_price": 100.0,
                "pnl": 0.0,
                "exit_reason": "signal",
                "open": false
            }]
        }]
    });
    MultiRequest::from_value(&v).unwrap()
}

#[test]
fn zero_duration_trade_contributes_no_exposure() {
    // exit == entry: the half-open [entry, exit) interval is empty, so the
    // trade must not move any exposure statistic.
    let report = exposure_report(&request_with_exit(500));
    let exposure = &report.per_instrument[0];
    assert_eq!(exposure.instrument_id, "binance:spot:BTCUSDT");
    assert_eq!(exposure.time_in_market_ms, 0);
    assert_eq!(exposure.time_in_market_frac, 0.0);
    assert_eq!(report.concurrent.max_concurrent, 0);
    assert_eq!(report.concurrent.time_with_any_position_ms, 0);
    assert_eq!(report.concurrent.avg_concurrent, 0.0);
}
