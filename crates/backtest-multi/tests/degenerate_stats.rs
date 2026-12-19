// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Degenerate trade-statistic edges of the aggregation, through the public
//! API only: breakeven trades resetting win/loss streaks in the per-symbol
//! table, the zero-trade instrument's all-NaN row, an all-wins run whose
//! profit factor is `+inf`, and a bar-less instrument dropping out of the
//! correlation matrix as `NaN`.

use joseph_backtest_multi::correlation::compute_correlation;
use joseph_backtest_multi::persymbol::compute_per_symbol;
use joseph_backtest_multi::request::MultiRequest;
use joseph_backtest_multi::summary::compute_headline;
use serde_json::{Value, json};

fn trade(pnl: f64) -> Value {
    json!({
        "entry_time_ms": 0,
        "exit_time_ms": 1,
        "direction": "long",
        "quantity": 1.0,
        "entry_price": 100.0,
        "exit_price": 100.0,
        "pnl": pnl,
        "exit_reason": "signal",
        "open": false
    })
}

fn single_instrument_request(equity_curve: Value, trades: Value) -> MultiRequest {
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
            "equity_curve": equity_curve,
            "trades": trades
        }]
    });
    MultiRequest::from_value(&v).unwrap()
}

fn trades_with_pnls(pnls: &[f64]) -> Value {
    Value::Array(pnls.iter().map(|p| trade(*p)).collect())
}

#[test]
fn breakeven_trade_resets_win_and_loss_streaks() {
    // A breakeven trade (pnl exactly 0.0) is neither win nor loss and breaks
    // both streaks: the longest runs here are 2 wins and 2 losses, not the
    // 4 wins a non-resetting counter would report.
    let req = single_instrument_request(
        json!([[0, 10_000.0], [1, 10_500.0]]),
        trades_with_pnls(&[10.0, 0.0, -5.0, 3.0, 3.0, 0.0, -5.0, -5.0]),
    );
    let row = &compute_per_symbol(&req)[0];
    assert_eq!(row.trades, 8);
    assert_eq!(row.wins, 3);
    assert_eq!(row.losses, 3);
    assert_eq!(row.max_consecutive_wins, 2);
    assert_eq!(row.max_consecutive_losses, 2);
    assert_eq!(row.net_pnl, 1.0);
    assert_eq!(row.best_trade, 10.0);
    assert_eq!(row.worst_trade, -5.0);
}

#[test]
fn zero_trade_instrument_yields_the_undefined_row() {
    // No trades: win-rate, profit factor and best/worst trade are NaN (the
    // crate-wide "NaN means undefined" convention), the averages are 0.0 and
    // no streak exists.
    let req =
        single_instrument_request(json!([[0, 10_000.0], [1, 10_000.0]]), trades_with_pnls(&[]));
    let row = &compute_per_symbol(&req)[0];
    assert_eq!(row.trades, 0);
    assert_eq!(row.wins, 0);
    assert_eq!(row.losses, 0);
    assert!(row.win_rate.is_nan());
    assert!(row.profit_factor.is_nan());
    assert_eq!(row.avg_win, 0.0);
    assert_eq!(row.avg_loss, 0.0);
    assert!(row.best_trade.is_nan());
    assert!(row.worst_trade.is_nan());
    assert_eq!(row.max_consecutive_wins, 0);
    assert_eq!(row.max_consecutive_losses, 0);
    assert_eq!(row.net_pnl, 0.0);
}

#[test]
fn all_wins_profit_factor_is_infinite() {
    // Profit factor divides gross winning P&L by gross losing P&L; with no
    // losing trade the quotient is +inf — in the per-symbol row and in the
    // pooled headline alike.
    let req = single_instrument_request(
        json!([[0, 10_000.0], [1, 10_012.0]]),
        trades_with_pnls(&[4.0, 6.0, 2.0]),
    );
    let rows = compute_per_symbol(&req);
    let headline = compute_headline(&req, &rows);
    assert_eq!(headline.instruments, 1);
    assert_eq!(headline.trades, 3);
    assert_eq!(headline.wins, 3);
    assert_eq!(headline.losses, 0);
    assert_eq!(headline.win_rate, 1.0);
    assert_eq!(headline.profit_factor, f64::INFINITY);
    assert_eq!(headline.net_pnl, 12.0);
    assert_eq!(headline.avg_win, 4.0);
    assert_eq!(headline.avg_loss, 0.0);
    assert_eq!(rows[0].profit_factor, f64::INFINITY);
}

#[test]
fn bar_less_instrument_drops_out_of_the_correlation_matrix() {
    // The grid is the union of bar timestamps: an instrument with no bars
    // never enters it, its aligned returns stay NaN and the pair has fewer
    // than two aligned bars — undefined per the NaN convention, while the
    // diagonal stays 1.0 and both summaries stay NaN.
    let v = json!({
        "from_ms": 0,
        "to_ms": 2,
        "periods_per_year": 252.0,
        "account_currency": "USD",
        "instruments": [
            {
                "instrument_id": "binance:spot:BTCUSDT",
                "venue": "binance",
                "asset_class": "CRYPTO",
                "market_type": "spot",
                "initial_equity": 100.0,
                "equity_curve": [[0, 100.0], [1, 101.0], [2, 102.0]],
                "trades": []
            },
            {
                "instrument_id": "binance:spot:ETHUSDT",
                "venue": "binance",
                "asset_class": "CRYPTO",
                "market_type": "spot",
                "initial_equity": 100.0,
                "equity_curve": [],
                "trades": []
            }
        ]
    });
    let req = MultiRequest::from_value(&v).unwrap();
    let report = compute_correlation(&req);
    assert_eq!(
        report.labels,
        vec![
            "binance:spot:BTCUSDT".to_string(),
            "binance:spot:ETHUSDT".to_string()
        ]
    );
    assert_eq!(report.matrix[0][0], 1.0);
    assert_eq!(report.matrix[1][1], 1.0);
    assert!(report.matrix[0][1].is_nan());
    assert!(report.matrix[1][0].is_nan());
    assert!(report.average_pairwise.is_nan());
    assert!(report.diversification_score.is_nan());
}
