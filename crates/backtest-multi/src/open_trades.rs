// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! The positions still open at the window end: one [`OpenTrade`] per trade
//! record with `open == true`, in request order (instruments first, then
//! each instrument's trades).

use crate::request::{Direction, MultiRequest};

/// One position still open at the window end.
#[derive(Clone, Debug)]
pub struct OpenTrade {
    /// Venue-qualified instrument id.
    pub instrument_id: String,
    /// `"long"` or `"short"`.
    pub direction: String,
    /// Bar start of the entry, epoch milliseconds.
    pub entry_time_ms: i64,
    /// Entry price, in quote-currency units.
    pub entry_price: f64,
    /// Positive base-asset quantity.
    pub quantity: f64,
    /// Current/unrealised P&L exactly as supplied in the request, in
    /// account currency.
    pub pnl: f64,
    /// Exit-reason tag carried by the trade record.
    pub exit_reason: String,
}

/// Returns every open trade in the run, in request order.
pub fn open_trades(req: &MultiRequest) -> Vec<OpenTrade> {
    req.instruments
        .iter()
        .flat_map(|inst| {
            inst.trades
                .iter()
                .filter(|t| t.open)
                .map(move |t| OpenTrade {
                    instrument_id: inst.instrument_id.clone(),
                    direction: match t.direction {
                        Direction::Long => "long".to_string(),
                        Direction::Short => "short".to_string(),
                    },
                    entry_time_ms: t.entry_time_ms,
                    entry_price: t.entry_price,
                    quantity: t.quantity,
                    pnl: t.pnl,
                    exit_reason: t.exit_reason.clone(),
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Direction, InstrumentRun, TradeRecord};

    fn trade(
        entry: i64,
        direction: Direction,
        quantity: f64,
        entry_price: f64,
        pnl: f64,
        open: bool,
    ) -> TradeRecord {
        TradeRecord {
            entry_time_ms: entry,
            exit_time_ms: if open { None } else { Some(entry + 10) },
            direction,
            quantity,
            entry_price,
            exit_price: if open { None } else { Some(entry_price) },
            pnl,
            exit_reason: if open {
                "open".to_string()
            } else {
                "signal".to_string()
            },
            open,
        }
    }

    fn inst(id: &str, trades: Vec<TradeRecord>) -> InstrumentRun {
        InstrumentRun {
            instrument_id: id.to_string(),
            venue: "binance".to_string(),
            asset_class: "CRYPTO".to_string(),
            market_type: "spot".to_string(),
            initial_equity: 10_000.0,
            equity_curve: Vec::new(),
            trades,
        }
    }

    fn req(instruments: Vec<InstrumentRun>) -> MultiRequest {
        MultiRequest {
            from_ms: 0,
            to_ms: 1_000,
            periods_per_year: 252.0,
            rf: 0.0,
            account_currency: "USD".to_string(),
            instruments,
        }
    }

    #[test]
    fn filters_open_trades_in_request_order() {
        let r = req(vec![
            inst(
                "X",
                vec![
                    trade(100, Direction::Long, 1.0, 50.0, 5.0, false),
                    trade(200, Direction::Short, 2.0, 60.0, -3.0, true),
                    trade(300, Direction::Long, 0.5, 70.0, 1.0, false),
                ],
            ),
            inst(
                "Y",
                vec![trade(150, Direction::Short, 3.0, 80.0, 7.5, true)],
            ),
        ]);
        let out = open_trades(&r);

        assert_eq!(out.len(), 2);

        // X's open trade comes first, then Y's — request order.
        assert_eq!(out[0].instrument_id, "X");
        assert_eq!(out[0].direction, "short");
        assert_eq!(out[0].entry_time_ms, 200);
        assert!((out[0].entry_price - 60.0).abs() < 1e-12);
        assert!((out[0].quantity - 2.0).abs() < 1e-12);
        assert!((out[0].pnl - (-3.0)).abs() < 1e-12);
        assert_eq!(out[0].exit_reason, "open");

        assert_eq!(out[1].instrument_id, "Y");
        assert_eq!(out[1].direction, "short");
        assert_eq!(out[1].entry_time_ms, 150);
        assert!((out[1].pnl - 7.5).abs() < 1e-12);
    }

    #[test]
    fn long_direction_string() {
        let r = req(vec![inst(
            "X",
            vec![trade(100, Direction::Long, 1.0, 10.0, 0.0, true)],
        )]);
        let out = open_trades(&r);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].direction, "long");
    }

    #[test]
    fn no_open_trades_is_empty() {
        let r = req(vec![inst(
            "X",
            vec![
                trade(100, Direction::Long, 1.0, 10.0, 1.0, false),
                trade(200, Direction::Short, 1.0, 20.0, -1.0, false),
            ],
        )]);
        assert!(open_trades(&r).is_empty());
    }
}
