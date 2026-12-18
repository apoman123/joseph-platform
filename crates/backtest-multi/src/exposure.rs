// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Time-in-market and concurrent-position statistics: per-instrument
//! exposure fractions plus a sweep-line count of how many positions were
//! open simultaneously across the whole multi-run.
//!
//! Interval convention: every trade occupies the half-open interval
//! `[entry_time_ms, exit)`, where `exit` is `exit_time_ms`, or — for a
//! trade still open at the window end — `req.to_ms`. Because intervals are
//! half-open, a trade exiting at exactly the instant another one enters
//! does not count as concurrent, and back-to-back trades on one instrument
//! never double-count the boundary instant.

use crate::request::{MultiRequest, TradeRecord};

/// One instrument's time-in-market exposure.
#[derive(Clone, Debug)]
pub struct InstrumentExposure {
    /// Venue-qualified instrument id.
    pub instrument_id: String,
    /// Milliseconds the instrument held at least one position: the sum of
    /// `(exit - entry)` over its trades, an open trade counting to the
    /// window end.
    pub time_in_market_ms: i64,
    /// `time_in_market_ms / (to_ms - from_ms)`; `0.0` when the window is
    /// non-positive.
    pub time_in_market_frac: f64,
}

/// Concurrency of open positions across every instrument over the window.
#[derive(Clone, Debug)]
pub struct ConcurrentStats {
    /// Peak number of simultaneously open positions.
    pub max_concurrent: usize,
    /// Time-weighted average of the simultaneous-position count over
    /// `[from_ms, to_ms]`; `0.0` when the window is non-positive.
    pub avg_concurrent: f64,
    /// Milliseconds where at least one position was open.
    pub time_with_any_position_ms: i64,
}

/// Per-instrument exposure plus cross-instrument concurrency statistics.
#[derive(Clone, Debug)]
pub struct ExposureReport {
    /// One entry per instrument, in request order.
    pub per_instrument: Vec<InstrumentExposure>,
    /// Concurrency across every instrument's trades.
    pub concurrent: ConcurrentStats,
}

/// Computes the exposure report for a multi-run.
///
/// Trade intervals are assumed to fall inside `[from_ms, to_ms]` per the
/// request contract; open trades are extended to `to_ms`. Degenerate
/// intervals (`exit <= entry`) contribute nothing.
pub fn exposure_report(req: &MultiRequest) -> ExposureReport {
    let window_ms = req.to_ms - req.from_ms;
    let per_instrument = req
        .instruments
        .iter()
        .map(|inst| {
            let ms: i64 = inst
                .trades
                .iter()
                .map(|t| trade_exit_ms(t, req.to_ms) - t.entry_time_ms)
                .sum();
            let frac = if window_ms > 0 {
                ms as f64 / window_ms as f64
            } else {
                0.0
            };
            InstrumentExposure {
                instrument_id: inst.instrument_id.clone(),
                time_in_market_ms: ms,
                time_in_market_frac: frac,
            }
        })
        .collect();
    let concurrent = concurrent_stats(req);
    ExposureReport {
        per_instrument,
        concurrent,
    }
}

/// Exit instant of a trade: its recorded exit, or the window end while open.
fn trade_exit_ms(trade: &TradeRecord, to_ms: i64) -> i64 {
    trade.exit_time_ms.unwrap_or(to_ms)
}

/// Sweep-line concurrency over every trade interval of every instrument.
fn concurrent_stats(req: &MultiRequest) -> ConcurrentStats {
    // Half-open [entry, exit) intervals as sweep events. Sorting by
    // (time, delta) puts exits (-1) before entries (+1) at equal instants,
    // so touching intervals never count as concurrent.
    let mut events: Vec<(i64, i64)> = Vec::new();
    for inst in &req.instruments {
        for trade in &inst.trades {
            let exit = trade_exit_ms(trade, req.to_ms);
            if exit > trade.entry_time_ms {
                events.push((trade.entry_time_ms, 1));
                events.push((exit, -1));
            }
        }
    }
    events.sort_unstable();

    let window_ms = req.to_ms - req.from_ms;
    let mut count: i64 = 0;
    let mut max_concurrent: usize = 0;
    let mut weighted_ms: i64 = 0;
    let mut any_ms: i64 = 0;
    let mut last_ms = req.from_ms;
    for &(time_ms, delta) in &events {
        if time_ms > last_ms {
            let dt = time_ms - last_ms;
            if count > 0 {
                any_ms += dt;
                weighted_ms += count * dt;
            }
        }
        count += delta;
        max_concurrent = max_concurrent.max(count.max(0) as usize);
        last_ms = last_ms.max(time_ms);
    }
    // Defensive tail: well-formed data always ends on an exit event, so the
    // count is back to zero here.
    if last_ms < req.to_ms && count > 0 {
        let dt = req.to_ms - last_ms;
        any_ms += dt;
        weighted_ms += count * dt;
    }
    let avg_concurrent = if window_ms > 0 {
        weighted_ms as f64 / window_ms as f64
    } else {
        0.0
    };
    ConcurrentStats {
        max_concurrent,
        avg_concurrent,
        time_with_any_position_ms: any_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::{Direction, InstrumentRun};

    fn trade(entry: i64, exit: Option<i64>) -> TradeRecord {
        TradeRecord {
            entry_time_ms: entry,
            exit_time_ms: exit,
            direction: Direction::Long,
            quantity: 1.0,
            entry_price: 100.0,
            exit_price: None,
            pnl: 0.0,
            exit_reason: "signal".to_string(),
            open: exit.is_none(),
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
    fn overlapping_trades_sweep() {
        // A: [100, 400) and [300, 600); B: [500, 800).
        // Overlap of A's two trades: 100 ms; A+B overlap: 100 ms.
        let r = req(vec![
            inst("A", vec![trade(100, Some(400)), trade(300, Some(600))]),
            inst("B", vec![trade(500, Some(800))]),
        ]);
        let report = exposure_report(&r);

        assert_eq!(report.per_instrument.len(), 2);
        assert_eq!(report.per_instrument[0].instrument_id, "A");
        assert_eq!(report.per_instrument[0].time_in_market_ms, 600);
        assert!((report.per_instrument[0].time_in_market_frac - 0.6).abs() < 1e-12);
        assert_eq!(report.per_instrument[1].instrument_id, "B");
        assert_eq!(report.per_instrument[1].time_in_market_ms, 300);
        assert!((report.per_instrument[1].time_in_market_frac - 0.3).abs() < 1e-12);

        // Position-count timeline: 0 on [0, 100), 1 on [100, 300), 2 on
        // [300, 400), 1 on [400, 500), 2 on [500, 600), 1 on [600, 800),
        // 0 on [800, 1000).
        let c = &report.concurrent;
        assert_eq!(c.max_concurrent, 2);
        assert_eq!(c.time_with_any_position_ms, 700);
        // Time-weighted area: 200 + 200 + 100 + 200 + 200 = 900 ms.
        assert!((c.avg_concurrent - 0.9).abs() < 1e-12);
    }

    #[test]
    fn open_trade_counts_to_window_end() {
        let r = req(vec![inst("A", vec![trade(200, None)])]);
        let report = exposure_report(&r);

        assert_eq!(report.per_instrument[0].time_in_market_ms, 800);
        assert!((report.per_instrument[0].time_in_market_frac - 0.8).abs() < 1e-12);
        let c = &report.concurrent;
        assert_eq!(c.max_concurrent, 1);
        assert_eq!(c.time_with_any_position_ms, 800);
        assert!((c.avg_concurrent - 0.8).abs() < 1e-12);
    }

    #[test]
    fn touching_trades_do_not_overlap() {
        // Half-open convention: [100, 300) and [300, 500) never coexist.
        let r = req(vec![inst(
            "A",
            vec![trade(100, Some(300)), trade(300, Some(500))],
        )]);
        let report = exposure_report(&r);

        assert_eq!(report.per_instrument[0].time_in_market_ms, 400);
        let c = &report.concurrent;
        assert_eq!(c.max_concurrent, 1);
        assert_eq!(c.time_with_any_position_ms, 400);
        assert!((c.avg_concurrent - 0.4).abs() < 1e-12);
    }

    #[test]
    fn no_trades_reports_zero() {
        let r = req(vec![inst("A", Vec::new())]);
        let report = exposure_report(&r);

        assert_eq!(report.per_instrument[0].time_in_market_ms, 0);
        assert_eq!(report.per_instrument[0].time_in_market_frac, 0.0);
        let c = &report.concurrent;
        assert_eq!(c.max_concurrent, 0);
        assert_eq!(c.time_with_any_position_ms, 0);
        assert_eq!(c.avg_concurrent, 0.0);
    }

    #[test]
    fn non_positive_window_yields_zero_fractions() {
        let mut r = req(vec![inst("A", vec![trade(90, Some(110))])]);
        r.from_ms = 100;
        r.to_ms = 100;
        let report = exposure_report(&r);

        assert_eq!(report.per_instrument[0].time_in_market_frac, 0.0);
        assert_eq!(report.concurrent.avg_concurrent, 0.0);
    }
}
