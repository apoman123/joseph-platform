// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The Strategy Report: every metric on TradingView's tabs (Overview,
//! Performance, Trades analysis, Risk/performance ratios, List of trades,
//! Properties), computed from a broker run.
//!
//! Ported from OpenTern `crates/engine/src/report.rs` and the formulas of
//! `docs/metrics.md` at commit `3b1e4d7c026f587837fbf769f6d52d188d778bd6`.
//! Changes in the port:
//! - Sharpe and Sortino use the strategy's `risk_free_rate` (OpenTern fixed
//!   2%).
//! - A ratio or average with nothing to divide by is `None` (OpenTern used
//!   NaN or 0), so the report survives a JSON round trip.
//! - Trade percentages are of the entry value (see [`crate::ledger`]).
//! - New: per-side percentages, open P&L and largest trade percentages, the
//!   equity, drawdown and buy-and-hold series, the List of trades with
//!   cumulative profit, and the Properties tab.

use std::collections::BTreeMap;

use crate::analytics::{DEFAULT_DRAWS, DEFAULT_SEED, MonteCarlo, monte_carlo};
use crate::bar::Bar;
use crate::benchmark::{Benchmark, BenchmarkContext, benchmark};
use crate::broker::Broker;
use crate::ledger::{Trade, percent_of};
use crate::outcomes::{DEFAULT_CONFIDENCE, Outcomes, outcomes};
use crate::props::Props;
use crate::rolling::{DEFAULT_ROLLING_BARS, DEFAULT_ROLLING_TRADES, Rolling, rolling};
use crate::seasonality::{Seasonality, seasonality};
use crate::time::{day_of_week, hour_of_day, month_index, month_of_year};
use serde::{Deserialize, Serialize};

/// Returns the mean of `values`, `None` when there are none.
fn mean(values: impl IntoIterator<Item = f64>) -> Option<f64> {
    let (sum, count) = values
        .into_iter()
        .fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
    (count > 0).then(|| sum / count as f64)
}

/// Returns `a / b`, `None` when `b` is zero.
fn ratio(a: f64, b: f64) -> Option<f64> {
    (b != 0.0).then(|| a / b)
}

/// Metrics for one side (all, long or short) of the trades.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SideStats {
    /// Sum of closed trades' profit.
    pub net_profit: f64,
    /// `net_profit` in percent of initial capital.
    pub net_profit_pct: f64,
    /// Sum of winning trades' profit.
    pub gross_profit: f64,
    /// `gross_profit` in percent of initial capital.
    pub gross_profit_pct: f64,
    /// Sum of losing trades' loss, positive.
    pub gross_loss: f64,
    /// `gross_loss` in percent of initial capital.
    pub gross_loss_pct: f64,
    /// Gross profit / gross loss.
    pub profit_factor: Option<f64>,
    /// Commission of closed trades.
    pub commission: f64,
    /// Closed trades.
    pub total_trades: usize,
    /// Trades with a profit.
    pub winners: usize,
    /// Trades with a loss.
    pub losers: usize,
    /// Trades that broke even.
    pub even: usize,
    /// Winners in percent of closed trades.
    pub percent_profitable: Option<f64>,
    /// Average profit per trade (expected payoff).
    pub avg_trade: Option<f64>,
    /// Average of trades' profit percent.
    pub avg_trade_pct: Option<f64>,
    /// Average winning trade.
    pub avg_win: Option<f64>,
    /// Average of winning trades' profit percent.
    pub avg_win_pct: Option<f64>,
    /// Average losing trade (negative).
    pub avg_loss: Option<f64>,
    /// Average of losing trades' profit percent (negative).
    pub avg_loss_pct: Option<f64>,
    /// Average win / |average loss|.
    pub win_loss_ratio: Option<f64>,
    /// Largest winning trade.
    pub largest_win: Option<f64>,
    /// Largest winning trade's profit percent.
    pub largest_win_pct: Option<f64>,
    /// Largest winning trade in percent of gross profit.
    pub largest_win_pct_of_gross: Option<f64>,
    /// Largest losing trade (negative).
    pub largest_loss: Option<f64>,
    /// Largest losing trade's profit percent (negative).
    pub largest_loss_pct: Option<f64>,
    /// |Largest losing trade| in percent of gross loss.
    pub largest_loss_pct_of_gross: Option<f64>,
    /// Average bars in trades (exit bar − entry bar).
    pub avg_bars: Option<f64>,
    /// Average bars in winning trades.
    pub avg_bars_win: Option<f64>,
    /// Average bars in losing trades.
    pub avg_bars_loss: Option<f64>,
    /// Most contracts held at a bar close.
    pub max_contracts: f64,
    /// Open position's profit at the last close, after entry commission.
    pub open_pnl: f64,
    /// Open entries.
    pub open_trades: usize,
}

/// Returns the metrics of `trades` against `capital`, with positions
/// `position` kept by `keep` and the open-trade values `open`.
fn side(
    trades: &[&Trade],
    capital: f64,
    position: &[f64],
    keep: impl Fn(f64) -> bool,
    open: (f64, usize),
) -> SideStats {
    let wins: Vec<&Trade> = trades.iter().copied().filter(|t| t.pnl > 0.0).collect();
    let losses: Vec<&Trade> = trades.iter().copied().filter(|t| t.pnl < 0.0).collect();
    let net: f64 = trades.iter().map(|t| t.pnl).sum();
    let gross_profit: f64 = wins.iter().map(|t| t.pnl).sum();
    let gross_loss: f64 = -losses.iter().map(|t| t.pnl).sum::<f64>();
    let avg_win = mean(wins.iter().map(|t| t.pnl));
    let avg_loss = mean(losses.iter().map(|t| t.pnl));
    let bars = |set: &[&Trade]| mean(set.iter().map(|t| t.bars() as f64));
    let largest_win = wins.iter().map(|t| t.pnl).reduce(f64::max);
    let largest_loss = losses.iter().map(|t| t.pnl).reduce(f64::min);
    let n = trades.len();
    SideStats {
        net_profit: net,
        net_profit_pct: percent_of(net, capital),
        gross_profit,
        gross_profit_pct: percent_of(gross_profit, capital),
        gross_loss,
        gross_loss_pct: percent_of(gross_loss, capital),
        profit_factor: ratio(gross_profit, gross_loss),
        commission: trades.iter().map(|t| t.commission).sum(),
        total_trades: n,
        winners: wins.len(),
        losers: losses.len(),
        even: n - wins.len() - losses.len(),
        percent_profitable: ratio(wins.len() as f64 * 100.0, n as f64),
        avg_trade: mean(trades.iter().map(|t| t.pnl)),
        avg_trade_pct: mean(trades.iter().map(|t| t.profit_pct())),
        avg_win,
        avg_win_pct: mean(wins.iter().map(|t| t.profit_pct())),
        avg_loss,
        avg_loss_pct: mean(losses.iter().map(|t| t.profit_pct())),
        win_loss_ratio: avg_win.zip(avg_loss).and_then(|(w, l)| ratio(w, l.abs())),
        largest_win,
        largest_win_pct: wins.iter().map(|t| t.profit_pct()).reduce(f64::max),
        largest_win_pct_of_gross: largest_win.and_then(|w| ratio(w * 100.0, gross_profit)),
        largest_loss,
        largest_loss_pct: losses.iter().map(|t| t.profit_pct()).reduce(f64::min),
        largest_loss_pct_of_gross: largest_loss.and_then(|l| ratio(l.abs() * 100.0, gross_loss)),
        avg_bars: bars(trades),
        avg_bars_win: bars(&wins),
        avg_bars_loss: bars(&losses),
        max_contracts: position
            .iter()
            .filter(|p| keep(**p))
            .map(|p| p.abs())
            .fold(0.0, f64::max),
        open_pnl: open.0,
        open_trades: open.1,
    }
}

/// TradingView's Streaks: the longest runs of consecutive winning and
/// losing trades, by count and by total amount.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Streaks {
    /// Longest run of consecutive winning trades.
    pub longest_win_count: usize,
    /// Total profit of the longest winning run.
    pub longest_win_amount: f64,
    /// Longest run of consecutive losing trades.
    pub longest_loss_count: usize,
    /// Total loss of the longest losing run, positive.
    pub longest_loss_amount: f64,
    /// The current run of wins (+) or losses (−), 0 when the last trade
    /// broke even or there are no trades.
    pub current: i64,
}

/// Returns the Streaks of `trades`, in the order they closed. An even
/// trade (zero profit) breaks both runs.
fn streaks(trades: &[&Trade]) -> Streaks {
    let mut longest_win = (0usize, 0.0);
    let mut longest_loss = (0usize, 0.0);
    let mut win = (0usize, 0.0);
    let mut loss = (0usize, 0.0);
    for t in trades {
        if t.pnl > 0.0 {
            loss = (0, 0.0);
            win.0 += 1;
            win.1 += t.pnl;
            if win.0 > longest_win.0 {
                longest_win = win;
            }
        } else if t.pnl < 0.0 {
            win = (0, 0.0);
            loss.0 += 1;
            loss.1 += -t.pnl;
            if loss.0 > longest_loss.0 {
                longest_loss = loss;
            }
        } else {
            win = (0, 0.0);
            loss = (0, 0.0);
        }
    }
    let current = if win.0 >= loss.0 {
        win.0 as i64
    } else {
        -(loss.0 as i64)
    };
    Streaks {
        longest_win_count: longest_win.0,
        longest_win_amount: longest_win.1,
        longest_loss_count: longest_loss.0,
        longest_loss_amount: longest_loss.1,
        current,
    }
}

/// One bucket of TradingView's Time patterns: the trades opened in one
/// hour, day of week or month, with their win rate, net profit and average
/// length.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimeBucket {
    /// The bucket key: hour 0–23, day of week 0–6 (Sunday first) or month
    /// 1–12.
    pub key: i64,
    /// Trades opened in the bucket.
    pub trades: usize,
    /// Winning trades.
    pub winners: usize,
    /// Winners as a percent of the bucket's trades.
    pub win_rate: Option<f64>,
    /// Net profit of the bucket's trades.
    pub net_profit: f64,
    /// Average length of the bucket's trades in bars.
    pub avg_bars: Option<f64>,
}

/// Buckets `trades` by `key`, returning one TimeBucket per key that has
/// trades, sorted by key.
fn bucket(trades: &[&Trade], key: impl Fn(&Trade) -> i64) -> Vec<TimeBucket> {
    let mut groups: BTreeMap<i64, Vec<&Trade>> = BTreeMap::new();
    for t in trades {
        groups.entry(key(t)).or_default().push(t);
    }
    groups
        .into_iter()
        .map(|(k, ts)| {
            let winners = ts.iter().filter(|t| t.pnl > 0.0).count();
            TimeBucket {
                key: k,
                trades: ts.len(),
                winners,
                win_rate: ratio(winners as f64 * 100.0, ts.len() as f64),
                net_profit: ts.iter().map(|t| t.pnl).sum(),
                avg_bars: mean(ts.iter().map(|t| t.bars() as f64)),
            }
        })
        .collect()
}

/// TradingView's Time patterns: the trades bucketed by the hour, day of
/// week and month (UTC) they were opened in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimePatterns {
    /// Buckets by entry hour (UTC), only hours with trades.
    pub hour: Vec<TimeBucket>,
    /// Buckets by entry day of week (UTC, Sunday first).
    pub weekday: Vec<TimeBucket>,
    /// Buckets by entry month (1–12).
    pub month: Vec<TimeBucket>,
}

/// Returns the Time patterns of `trades`, bucketed by the hour, day of week
/// and month (UTC) they were opened in.
fn time_patterns(trades: &[&Trade]) -> TimePatterns {
    TimePatterns {
        hour: bucket(trades, |t| hour_of_day(t.entry_time_ms)),
        weekday: bucket(trades, |t| day_of_week(t.entry_time_ms)),
        month: bucket(trades, |t| month_of_year(t.entry_time_ms)),
    }
}

/// One row of TradingView's per-signal profit and loss: the trades opened
/// with one order comment, or with one order id when the comment is empty.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SignalStats {
    /// The signal: the entry comment, or the entry id when the comment is
    /// empty.
    pub signal: String,
    /// Trades with this signal.
    pub trades: usize,
    /// Winning trades.
    pub winners: usize,
    /// Winners as a percent of the signal's trades.
    pub win_rate: Option<f64>,
    /// Net profit of the signal's trades.
    pub net_profit: f64,
    /// Gross profit.
    pub gross_profit: f64,
    /// Gross loss, positive.
    pub gross_loss: f64,
}

/// Returns the per-signal profit and loss of `trades`, grouped by entry
/// signal (comment or id) and sorted by signal name.
fn signals(trades: &[&Trade]) -> Vec<SignalStats> {
    let mut groups: BTreeMap<String, Vec<&Trade>> = BTreeMap::new();
    for t in trades {
        groups
            .entry(signal_or(&t.entry_comment, &t.entry_id))
            .or_default()
            .push(t);
    }
    groups
        .into_iter()
        .map(|(signal, ts)| {
            let winners = ts.iter().filter(|t| t.pnl > 0.0).count();
            SignalStats {
                signal,
                trades: ts.len(),
                winners,
                win_rate: ratio(winners as f64 * 100.0, ts.len() as f64),
                net_profit: ts.iter().map(|t| t.pnl).sum(),
                gross_profit: ts.iter().filter(|t| t.pnl > 0.0).map(|t| t.pnl).sum(),
                gross_loss: -ts
                    .iter()
                    .filter(|t| t.pnl < 0.0)
                    .map(|t| t.pnl)
                    .sum::<f64>(),
            }
        })
        .collect()
}

/// One alternating segment of the close-to-close equity curve: a run-up
/// (trough to peak, `up`) or a drawdown (peak to trough).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Period {
    /// Whether the segment is a run-up (true) or a drawdown (false).
    pub up: bool,
    /// The bar the segment started from, its first extreme.
    pub start_bar: usize,
    /// The bar the segment ended at, its last extreme.
    pub end_bar: usize,
    /// The start bar's time, UTC epoch milliseconds.
    pub start_time_ms: i64,
    /// The end bar's time, UTC epoch milliseconds.
    pub end_time_ms: i64,
    /// The segment's length in bars, `end_bar - start_bar`.
    pub bars: usize,
    /// The segment's equity change: positive for a run-up, negative for
    /// a drawdown.
    pub amount: f64,
    /// `amount` in percent of the initial capital.
    pub amount_pct: f64,
}

/// Returns the Period from bar `from` to bar `to` of the equity `curve`
/// at `times`, relative to `capital`.
fn segment(times: &[i64], curve: &[f64], capital: f64, up: bool, from: usize, to: usize) -> Period {
    let amount = curve[to] - curve[from];
    Period {
        up,
        start_bar: from,
        end_bar: to,
        start_time_ms: times[from],
        end_time_ms: times[to],
        bars: to - from,
        amount,
        amount_pct: percent_of(amount, capital),
    }
}

/// Returns the alternating run-up and drawdown segments of the
/// close-to-close equity `curve` at `times`, TradingView's run-ups and
/// drawdowns periods: each segment runs from one extreme to the next
/// extreme in the other direction. The curve's first bar anchors the
/// first segment; flat stretches extend the segment they sit in; a curve
/// without movement has no segments.
fn periods(times: &[i64], curve: &[f64], capital: f64) -> Vec<Period> {
    let mut out: Vec<Period> = Vec::new();
    if curve.len() < 2 {
        return out;
    }
    // The direction of travel: 0 undecided, 1 up, −1 down. `start` is
    // the segment's first extreme, `extreme` the running extreme in the
    // direction of travel, `value` that extreme's equity.
    let mut dir = 0i32;
    let (mut start, mut extreme, mut value) = (0usize, 0usize, curve[0]);
    for i in 1..curve.len() {
        let v = curve[i];
        let reversed = match dir {
            0 => {
                if v != value {
                    dir = if v > value { 1 } else { -1 };
                    extreme = i;
                    value = v;
                }
                false
            }
            1 => {
                if v >= value {
                    extreme = i;
                    value = v;
                    false
                } else {
                    true
                }
            }
            _ => {
                if v <= value {
                    extreme = i;
                    value = v;
                    false
                } else {
                    true
                }
            }
        };
        if reversed {
            // The move ended at `extreme`; a new segment starts there.
            out.push(segment(times, curve, capital, dir == 1, start, extreme));
            start = extreme;
            dir = -dir;
            extreme = i;
            value = v;
        }
    }
    if dir != 0 {
        out.push(segment(times, curve, capital, dir == 1, start, extreme));
    }
    out
}

/// Drawdowns (peak to trough, `down`) or run-ups (trough to peak) of
/// `curve`: (largest, average, average length in bars).
pub(crate) fn excursions(curve: &[f64], down: bool) -> (f64, Option<f64>, Option<f64>) {
    let mut best = 0.0f64;
    let mut sizes = Vec::new();
    let mut lengths = Vec::new();
    let mut anchor = f64::NAN;
    let mut start = 0usize;
    let mut current = 0.0f64;
    for (i, &value) in curve.iter().enumerate() {
        let new_anchor = anchor.is_nan()
            || if down {
                value >= anchor
            } else {
                value <= anchor
            };
        if new_anchor {
            if current > 0.0 {
                sizes.push(current);
                lengths.push((i - start) as f64);
            }
            anchor = value;
            start = i;
            current = 0.0;
        } else {
            let distance = if down { anchor - value } else { value - anchor };
            current = current.max(distance);
            best = best.max(distance);
        }
    }
    if current > 0.0 {
        sizes.push(current);
        lengths.push((curve.len() - start) as f64);
    }
    (best, mean(sizes), mean(lengths))
}

/// Returns the percent size of the largest drawdown (`down`) or run-up of
/// `curve` starting from `capital`, relative to the peak (trough) it
/// started from, as TradingView shows it.
fn largest_move_pct(capital: f64, curve: &[f64], down: bool) -> f64 {
    let (mut anchor, mut best, mut pct) = (capital, 0.0f64, 0.0);
    for &value in curve {
        anchor = if down {
            anchor.max(value)
        } else {
            anchor.min(value)
        };
        let distance = if down { anchor - value } else { value - anchor };
        if distance > best && anchor > 0.0 {
            best = distance;
            pct = distance / anchor * 100.0;
        }
    }
    pct
}

/// TradingView's max equity drawdown and run-up (the headline "Max
/// drawdown"): from the peak (trough) of closed-trade equity to a trade's
/// worst (best) point while open, its entry commission counted; percent of
/// that peak (trough). Returns ((drawdown, %), (run-up, %)).
fn trade_excursions(broker: &Broker) -> ((f64, f64), (f64, f64)) {
    let capital = broker.props.initial_capital;
    let (mut equity, mut peak, mut trough) = (capital, capital, capital);
    let (mut drawdown, mut runup) = ((0.0f64, 0.0), (0.0f64, 0.0));
    let mut see = |equity: f64, peak: f64, trough: f64, worst: f64, best: f64, commission: f64| {
        let low = equity + worst - commission;
        let high = equity + best - commission;
        if peak - low > drawdown.0 && peak > 0.0 {
            drawdown = (peak - low, (peak - low) / peak * 100.0);
        }
        if high - trough > runup.0 && trough > 0.0 {
            runup = (high - trough, (high - trough) / trough * 100.0);
        }
    };
    for trade in &broker.trades {
        see(
            equity,
            peak,
            trough,
            trade.drawdown,
            trade.runup,
            trade.entry_commission,
        );
        equity += trade.pnl;
        peak = peak.max(equity);
        trough = trough.min(equity);
    }
    // Trades still open.
    let fx = broker.fx_rate();
    for lot in &broker.lots {
        see(
            equity,
            peak,
            trough,
            -lot.max_drawdown(fx),
            lot.max_runup(fx),
            lot.commission,
        );
    }
    (drawdown, runup)
}

/// Returns the monthly returns of an equity curve sampled at `times` (UTC
/// months).
pub(crate) fn monthly_returns(times: impl Iterator<Item = i64>, equity: &[f64]) -> Vec<f64> {
    let mut ends: Vec<f64> = Vec::new();
    let mut last_month = None;
    for (time, value) in times.zip(equity) {
        let month = month_index(time);
        if Some(month) != last_month {
            ends.push(*value);
            last_month = Some(month);
        } else if let Some(end) = ends.last_mut() {
            *end = *value;
        }
    }
    ends.windows(2)
        .map(|w| if w[0] != 0.0 { w[1] / w[0] - 1.0 } else { 0.0 })
        .collect()
}

/// Returns the Sharpe and Sortino ratios of monthly returns `returns` with
/// an annual risk-free rate of `risk_free_rate` percent: (mean − rf) over
/// the population standard deviation, and over the downside deviation
/// below rf.
pub(crate) fn sharpe_sortino(returns: &[f64], risk_free_rate: f64) -> (Option<f64>, Option<f64>) {
    if returns.len() < 2 {
        return (None, None);
    }
    let rf = risk_free_rate / 100.0 / 12.0;
    let n = returns.len() as f64;
    let mean = returns.iter().sum::<f64>() / n;
    let deviation = (returns.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt();
    let downside = (returns
        .iter()
        .map(|x| (x - rf).min(0.0).powi(2))
        .sum::<f64>()
        / n)
        .sqrt();
    let excess = mean - rf;
    (
        (deviation > 0.0).then(|| excess / deviation),
        (downside > 0.0).then(|| excess / downside),
    )
}

/// One bar of the equity chart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EquityPoint {
    /// Bar start, UTC epoch milliseconds.
    pub time_ms: i64,
    /// Equity at the close.
    pub equity: f64,
    /// Equity with the closed trades' commissions up to this bar added
    /// back: the curve a zero-commission run would have followed. Open
    /// positions' commissions are not yet in `equity`, so they are not
    /// added back either.
    pub gross_equity: f64,
    /// Lowest equity within the bar.
    pub equity_lo: f64,
    /// Highest equity within the bar.
    pub equity_hi: f64,
    /// Close equity's fall from its running peak, zero or more.
    pub drawdown: f64,
    /// `drawdown` in percent of the peak.
    pub drawdown_pct: f64,
    /// Equity of buying with the whole capital when the first position
    /// opens.
    pub buy_hold_equity: f64,
    /// Signed position at the close.
    pub position: f64,
}

/// One row of the List of trades: a closed trade, or an open one marked at
/// the last close.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TradeRow {
    /// Trade number, from 1.
    pub number: usize,
    /// Whether the trade is long.
    pub long: bool,
    /// Contracts.
    pub qty: f64,
    /// The entry's id.
    pub entry_id: String,
    /// The entry's signal: its comment, else its id.
    pub entry_signal: String,
    /// Entry bar index.
    pub entry_bar: usize,
    /// Entry bar start, UTC epoch milliseconds.
    pub entry_time_ms: i64,
    /// Entry price.
    pub entry_price: f64,
    /// The exit's id; `None` while open.
    pub exit_id: Option<String>,
    /// The exit's signal: its comment, else its id; `None` while open.
    pub exit_signal: Option<String>,
    /// Exit bar index; `None` while open.
    pub exit_bar: Option<usize>,
    /// Exit bar start; `None` while open.
    pub exit_time_ms: Option<i64>,
    /// Exit price, or the last close while open.
    pub exit_price: f64,
    /// Profit after commission (open: after entry commission).
    pub profit: f64,
    /// `profit` in percent of the entry value.
    pub profit_pct: f64,
    /// Running sum of `profit`.
    pub cum_profit: f64,
    /// `cum_profit` in percent of initial capital.
    pub cum_profit_pct: f64,
    /// Largest open profit, zero or more.
    pub runup: f64,
    /// `runup` in percent of the entry value.
    pub runup_pct: f64,
    /// Largest open loss, zero or less.
    pub drawdown: f64,
    /// `drawdown` in percent of the entry value.
    pub drawdown_pct: f64,
    /// Whether the trade is still open.
    pub open: bool,
}

/// One script input as the Properties tab lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InputValue {
    /// The input's title.
    pub name: String,
    /// Its value as displayed.
    pub value: String,
}

/// What the host knows about a run that the broker doesn't.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReportContext {
    /// The symbol, as the host names it.
    pub symbol: Option<String>,
    /// The chart timeframe, as the host names it.
    pub timeframe: Option<String>,
    /// The script's inputs.
    pub inputs: Vec<InputValue>,
    /// The benchmark the run names: its instrument and closes aligned
    /// one per bar. `None` when the run names no benchmark.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benchmark: Option<BenchmarkContext>,
}

/// The Properties tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Properties {
    /// The symbol.
    pub symbol: Option<String>,
    /// The chart timeframe.
    pub timeframe: Option<String>,
    /// Bars in the run.
    pub bars: usize,
    /// First bar start, UTC epoch milliseconds.
    pub first_bar_time_ms: Option<i64>,
    /// Last bar start.
    pub last_bar_time_ms: Option<i64>,
    /// First entry's bar start (the trading range).
    pub first_trade_time_ms: Option<i64>,
    /// Last fill's bar start.
    pub last_trade_time_ms: Option<i64>,
    /// The script's inputs.
    pub inputs: Vec<InputValue>,
    /// The strategy's properties.
    pub props: Props,
}

/// The Strategy Report.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// Starting equity.
    pub initial_capital: f64,
    /// Closed trades on both sides.
    pub all: SideStats,
    /// Long trades.
    pub long: SideStats,
    /// Short trades.
    pub short: SideStats,
    /// Open P&L in percent of initial capital.
    pub open_pnl_pct: f64,
    /// Buy and hold: the whole capital when the first position opens, to
    /// the last close.
    pub buy_hold_pnl: f64,
    /// `buy_hold_pnl` in percent of initial capital.
    pub buy_hold_pct: f64,
    /// Net profit − buy-and-hold profit.
    pub outperformance: f64,
    /// Sharpe ratio of monthly returns.
    pub sharpe: Option<f64>,
    /// Sortino ratio of monthly returns.
    pub sortino: Option<f64>,
    /// Compound annual growth rate, percent.
    pub cagr: Option<f64>,
    /// Account size required: max intrabar drawdown + max margin used.
    pub account_size_required: f64,
    /// Net profit in percent of the account size required.
    pub return_on_account_size: Option<f64>,
    /// Net profit in percent of |largest loss|.
    pub net_profit_pct_of_largest_loss: Option<f64>,
    /// Average margin on bars in the market.
    pub avg_margin_used: f64,
    /// Largest margin at a bar close.
    pub max_margin_used: f64,
    /// Net profit in percent of max margin used.
    pub margin_efficiency: Option<f64>,
    /// Margin calls.
    pub margin_calls: usize,
    /// Contracts liquidated by margin calls.
    pub liquidated_volume: f64,
    /// Largest single margin-call liquidation.
    pub largest_liquidated_volume: f64,
    /// Average margin of a closed trade: the mean margin on the bars the
    /// trade was in the market at a close (its entry bar up to, but not
    /// including, its exit bar). Trades that opened and closed on one bar
    /// contribute no sample; None when no trade has one.
    pub avg_margin_per_trade: Option<f64>,
    /// Net profit per unit of average margin used.
    pub avg_profit_per_unit_margin: Option<f64>,
    /// Max close-to-close equity drawdown.
    pub max_drawdown: f64,
    /// `max_drawdown` in percent of its peak.
    pub max_drawdown_pct: f64,
    /// TradingView's headline max equity drawdown (intrabar).
    pub max_drawdown_intrabar: f64,
    /// `max_drawdown_intrabar` in percent of its peak.
    pub max_drawdown_intrabar_pct: f64,
    /// Average close-to-close drawdown.
    pub avg_drawdown: Option<f64>,
    /// Average drawdown length in bars (peak to recovery).
    pub avg_drawdown_bars: Option<f64>,
    /// Max close-to-close equity run-up.
    pub max_runup: f64,
    /// `max_runup` in percent of its trough.
    pub max_runup_pct: f64,
    /// Max equity run-up (intrabar), the mirror of the headline drawdown.
    pub max_runup_intrabar: f64,
    /// `max_runup_intrabar` in percent of its trough.
    pub max_runup_intrabar_pct: f64,
    /// Average close-to-close run-up.
    pub avg_runup: Option<f64>,
    /// Average run-up length in bars.
    pub avg_runup_bars: Option<f64>,
    /// Net profit / max close-to-close drawdown.
    pub return_of_max_drawdown: Option<f64>,
    /// The alternating run-up and drawdown segments of the close-to-close
    /// equity curve.
    pub periods: Vec<Period>,
    /// Number of close-to-close drawdown segments.
    pub drawdown_periods: usize,
    /// Length in bars of the longest close-to-close drawdown segment.
    pub longest_drawdown_bars: Option<usize>,
    /// The equity's fall from its running peak at the last bar.
    pub current_drawdown: f64,
    /// `current_drawdown` in percent of the running peak.
    pub current_drawdown_pct: f64,
    /// Bars since the running peak (0 at a new high).
    pub current_drawdown_bars: usize,
    /// The equity chart, one point per bar.
    pub equity: Vec<EquityPoint>,
    /// The List of trades: closed trades, then open ones.
    pub trades: Vec<TradeRow>,
    /// Streaks of consecutive winning and losing trades.
    pub streaks: Streaks,
    /// Time patterns: trades by entry hour, day of week and month.
    pub time_patterns: TimePatterns,
    /// Profit and loss by entry signal.
    pub signals: Vec<SignalStats>,
    /// The Monte Carlo analytics of the closed trades' order permutation:
    /// the equity fan-chart bands, the final-equity and max-drawdown
    /// distributions and the risk of ruin. None when the run has no
    /// closed trades to permute.
    pub monte_carlo: Option<MonteCarlo>,
    /// The rolling-window analytics: the windows of consecutive closed
    /// trades and the windows of consecutive bars over the equity curve,
    /// each `None` when the run has too little data for its window.
    pub rolling: Option<Rolling>,
    /// The seasonality analytics: the realized profit and loss by month,
    /// year and weekday (bucketed on the trades' exit time), and the
    /// entry grid of profit and loss by entry hour and weekday. None
    /// without closed trades.
    pub seasonality: Option<Seasonality>,
    /// The trade-outcome analytics beyond TradingView: the VaR and CVaR
    /// of the trades' and the equity's returns, the pain and ulcer
    /// indexes of the equity curve's drawdowns, and the time in market.
    /// None without bars.
    pub outcomes: Option<Outcomes>,
    /// The benchmark analytics beyond TradingView: the comparison
    /// equity normalized to the initial capital and the alpha, beta and
    /// information ratio against the benchmark symbol. None when the
    /// run names no benchmark.
    pub benchmark: Option<Benchmark>,
    /// The Properties tab.
    pub properties: Properties,
}

/// Returns `signal`, or `id` when the signal is empty.
fn signal_or(signal: &str, id: &str) -> String {
    if signal.is_empty() {
        id.to_owned()
    } else {
        signal.to_owned()
    }
}

/// Returns the List of trades of `broker`, open trades marked at `last_close`.
fn trade_rows(broker: &Broker, last_close: f64) -> Vec<TradeRow> {
    let capital = broker.props.initial_capital;
    let mut cum = 0.0;
    let mut rows: Vec<TradeRow> = broker
        .trades
        .iter()
        .enumerate()
        .map(|(i, trade)| {
            cum += trade.pnl;
            TradeRow {
                number: i + 1,
                long: trade.long,
                qty: trade.qty,
                entry_id: trade.entry_id.clone(),
                entry_signal: signal_or(&trade.entry_comment, &trade.entry_id),
                entry_bar: trade.entry_bar,
                entry_time_ms: trade.entry_time_ms,
                entry_price: trade.entry_price,
                exit_id: Some(trade.exit_id.clone()),
                exit_signal: Some(signal_or(&trade.exit_comment, &trade.exit_id)),
                exit_bar: Some(trade.exit_bar),
                exit_time_ms: Some(trade.exit_time_ms),
                exit_price: trade.exit_price,
                profit: trade.pnl,
                profit_pct: trade.profit_pct(),
                cum_profit: cum,
                cum_profit_pct: percent_of(cum, capital),
                runup: trade.runup,
                runup_pct: trade.runup_pct(),
                drawdown: trade.drawdown,
                drawdown_pct: trade.drawdown_pct(),
                open: false,
            }
        })
        .collect();
    let fx = broker.fx_rate();
    let closed = rows.len();
    for (i, lot) in broker.lots.iter().enumerate() {
        let profit = lot.profit(last_close, fx);
        let open_cum = cum + profit;
        rows.push(TradeRow {
            number: closed + i + 1,
            long: lot.long,
            qty: lot.qty,
            entry_id: lot.id.clone(),
            entry_signal: signal_or(&lot.comment, &lot.id),
            entry_bar: lot.bar,
            entry_time_ms: lot.time_ms,
            entry_price: lot.price,
            exit_id: None,
            exit_signal: None,
            exit_bar: None,
            exit_time_ms: None,
            exit_price: last_close,
            profit,
            profit_pct: percent_of(profit, lot.entry_value),
            cum_profit: open_cum,
            cum_profit_pct: percent_of(open_cum, capital),
            runup: lot.max_runup(fx),
            runup_pct: percent_of(lot.max_runup(fx), lot.entry_value),
            drawdown: -lot.max_drawdown(fx),
            drawdown_pct: -percent_of(lot.max_drawdown(fx), lot.entry_value),
            open: true,
        });
    }
    rows
}

impl Report {
    /// Returns the report of `broker` after running over `bars`.
    pub fn new(broker: &Broker, bars: &[Bar]) -> Self {
        Self::with_context(broker, bars, &ReportContext::default())
    }

    /// Returns the report of `broker` after running over `bars`, with the
    /// host's `context` on the Properties tab.
    pub fn with_context(broker: &Broker, bars: &[Bar], context: &ReportContext) -> Self {
        let capital = broker.props.initial_capital;
        let fx = broker.fx_rate();
        let n = bars.len().min(broker.equity.len());
        let last_close = n.checked_sub(1).map_or(0.0, |i| bars[i].close);
        let all: Vec<&Trade> = broker.trades.iter().collect();
        let longs: Vec<&Trade> = broker.trades.iter().filter(|t| t.long).collect();
        let shorts: Vec<&Trade> = broker.trades.iter().filter(|t| !t.long).collect();
        let open = |long: Option<bool>| {
            let lots = broker
                .lots
                .iter()
                .filter(|lot| long.is_none_or(|l| lot.long == l));
            lots.fold((0.0, 0usize), |(pnl, count), lot| {
                (pnl + lot.profit(last_close, fx), count + 1)
            })
        };
        let open_all = open(None);
        let position = &broker.position;
        let mut report = Self {
            initial_capital: capital,
            all: side(&all, capital, position, |_| true, open_all),
            long: side(&longs, capital, position, |p| p > 0.0, open(Some(true))),
            short: side(&shorts, capital, position, |p| p < 0.0, open(Some(false))),
            open_pnl_pct: percent_of(open_all.0, capital),
            margin_calls: broker.margin_calls.len(),
            liquidated_volume: broker.margin_calls.iter().sum(),
            largest_liquidated_volume: broker.margin_calls.iter().copied().fold(0.0, f64::max),
            trades: trade_rows(broker, last_close),
            ..Self::default()
        };
        report.properties = Properties {
            symbol: context.symbol.clone(),
            timeframe: context.timeframe.clone(),
            bars: n,
            first_bar_time_ms: bars.first().map(|bar| bar.time_ms),
            last_bar_time_ms: n.checked_sub(1).map(|i| bars[i].time_ms),
            first_trade_time_ms: broker.fills.first().map(|fill| fill.time_ms),
            last_trade_time_ms: broker.fills.last().map(|fill| fill.time_ms),
            inputs: context.inputs.clone(),
            props: broker.props.clone(),
        };
        report.streaks = streaks(&all);
        report.time_patterns = time_patterns(&all);
        report.signals = signals(&all);
        report.monte_carlo = monte_carlo(
            &all.iter().map(|t| t.pnl).collect::<Vec<f64>>(),
            capital,
            DEFAULT_DRAWS,
            DEFAULT_SEED,
        );
        report.rolling = rolling(
            &broker.trades,
            &broker.equity[..n],
            &bars[..n]
                .iter()
                .map(|bar| bar.time_ms)
                .collect::<Vec<i64>>(),
            capital,
            DEFAULT_ROLLING_TRADES,
            DEFAULT_ROLLING_BARS,
        );
        report.seasonality = seasonality(&broker.trades);
        let ((dd_intrabar, dd_intrabar_pct), (ru_intrabar, ru_intrabar_pct)) =
            trade_excursions(broker);
        report.max_drawdown_intrabar = dd_intrabar;
        report.max_drawdown_intrabar_pct = dd_intrabar_pct;
        report.max_runup_intrabar = ru_intrabar;
        report.max_runup_intrabar_pct = ru_intrabar_pct;
        let net = report.all.net_profit;
        report.net_profit_pct_of_largest_loss = report
            .all
            .largest_loss
            .and_then(|l| ratio(net * 100.0, l.abs()));
        if n == 0 {
            report.account_size_required = dd_intrabar;
            report.return_on_account_size = ratio(net * 100.0, dd_intrabar);
            return report;
        }
        let equity = &broker.equity[..n];
        report.outcomes = outcomes(
            &broker.trades,
            equity,
            position,
            capital,
            DEFAULT_CONFIDENCE,
        );
        report.benchmark = context.benchmark.as_ref().and_then(|bench| {
            benchmark(
                bench,
                equity,
                &bars[..n]
                    .iter()
                    .map(|bar| bar.time_ms)
                    .collect::<Vec<i64>>(),
                capital,
            )
        });
        // TradingView's benchmark buys the security when the strategy's
        // first position opens, not at the first bar's open; before any
        // fill the first bar's open stands in. The fill price carries the
        // configured slippage.
        let first_open = broker
            .fills
            .first()
            .map(|fill| fill.price)
            .filter(|price| *price > 0.0)
            .unwrap_or(bars[0].open);
        if first_open > 0.0 {
            report.buy_hold_pct = (last_close / first_open - 1.0) * 100.0;
            report.buy_hold_pnl = capital * (last_close / first_open - 1.0);
        }
        report.outperformance = net - report.buy_hold_pnl;
        let returns = monthly_returns(bars[..n].iter().map(|bar| bar.time_ms), equity);
        (report.sharpe, report.sortino) = sharpe_sortino(&returns, broker.props.risk_free_rate);
        let final_equity = equity[n - 1];
        let days = (bars[n - 1].time_ms - bars[0].time_ms) as f64 / 86_400_000.0;
        report.cagr = (days > 0.0 && final_equity > 0.0 && capital > 0.0)
            .then(|| ((final_equity / capital).powf(365.0 / days) - 1.0) * 100.0);
        let (dd, avg_dd, dd_bars) = excursions(equity, true);
        let (ru, avg_ru, ru_bars) = excursions(equity, false);
        report.max_drawdown = dd;
        report.max_drawdown_pct = largest_move_pct(capital, equity, true);
        report.avg_drawdown = avg_dd;
        report.avg_drawdown_bars = dd_bars;
        report.max_runup = ru;
        report.max_runup_pct = largest_move_pct(capital, equity, false);
        report.avg_runup = avg_ru;
        report.avg_runup_bars = ru_bars;
        report.return_of_max_drawdown = ratio(net, dd);
        // Margin: position value × margin %, on every bar.
        let margin_at: Vec<f64> = (0..n)
            .map(|i| {
                let pos = broker.position.get(i).copied().unwrap_or(0.0);
                pos.abs() * bars[i].close * fx * broker.props.margin_ratio(pos > 0.0)
            })
            .collect();
        let margins: Vec<f64> = margin_at
            .iter()
            .copied()
            .filter(|margin| *margin > 0.0)
            .collect();
        report.avg_margin_used = mean(margins.iter().copied()).unwrap_or(0.0);
        report.max_margin_used = margins.iter().copied().fold(0.0, f64::max);
        report.margin_efficiency = ratio(net * 100.0, report.max_margin_used);
        report.avg_profit_per_unit_margin = ratio(net, report.avg_margin_used);
        // Average margin of a closed trade: the mean margin on the bars
        // it was in the market at a close.
        let (mut trade_margin_sum, mut trade_margin_count) = (0.0, 0.0);
        for trade in &broker.trades {
            let end = trade.exit_bar.min(n - 1);
            if let Some(margin) = mean((trade.entry_bar..end).map(|i| margin_at[i])) {
                trade_margin_sum += margin;
                trade_margin_count += 1.0;
            }
        }
        report.avg_margin_per_trade =
            (trade_margin_count > 0.0).then(|| trade_margin_sum / trade_margin_count);
        // TradingView's published formula: the max margin used plus the
        // max intrabar drawdown, with no cap at the initial capital.
        report.account_size_required = dd_intrabar + report.max_margin_used;
        report.return_on_account_size = ratio(net * 100.0, report.account_size_required);
        // TradingView's run-up and drawdown periods, and the drawdown
        // stats of the equity curve's running peak.
        let times: Vec<i64> = bars[..n].iter().map(|bar| bar.time_ms).collect();
        report.periods = periods(&times, equity, capital);
        let down_lengths: Vec<usize> = report
            .periods
            .iter()
            .filter(|period| !period.up)
            .map(|period| period.bars)
            .collect();
        report.drawdown_periods = down_lengths.len();
        report.longest_drawdown_bars = down_lengths.iter().copied().max();
        // A trade's commission enters equity at its exit bar; the gross
        // curve adds the closed trades' commissions back.
        let mut commission_by_bar = vec![0.0f64; n];
        for trade in &broker.trades {
            commission_by_bar[trade.exit_bar.min(n - 1)] += trade.commission;
        }
        let mut peak = capital;
        let mut peak_bar = 0usize;
        let mut commissions = 0.0;
        let mut points = Vec::with_capacity(n);
        for i in 0..n {
            if equity[i] > peak {
                peak = equity[i];
                peak_bar = i;
            }
            commissions += commission_by_bar[i];
            let drawdown = (peak - equity[i]).max(0.0);
            points.push(EquityPoint {
                time_ms: bars[i].time_ms,
                equity: equity[i],
                gross_equity: equity[i] + commissions,
                equity_lo: broker.equity_lo.get(i).copied().unwrap_or(equity[i]),
                equity_hi: broker.equity_hi.get(i).copied().unwrap_or(equity[i]),
                drawdown,
                drawdown_pct: percent_of(drawdown, peak),
                buy_hold_equity: if first_open > 0.0 {
                    capital * bars[i].close / first_open
                } else {
                    capital
                },
                position: broker.position.get(i).copied().unwrap_or(0.0),
            });
        }
        report.equity = points;
        let last = equity[n - 1];
        report.current_drawdown = (peak - last).max(0.0);
        report.current_drawdown_pct = percent_of(report.current_drawdown, peak);
        report.current_drawdown_bars = if last < peak { n - 1 - peak_bar } else { 0 };
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::order::{Order, OrderKind};

    /// Returns a bar on day `day` with the given prices.
    fn bar(day: i64, open: f64, high: f64, low: f64, close: f64) -> Bar {
        Bar::new(day * 86_400_000, open, high, low, close, 1.0)
    }

    /// Returns a closed long trade of one contract at 100 with `pnl`, the
    /// worst open loss `drawdown` and `entry_commission`.
    fn trade(pnl: f64, drawdown: f64, entry_commission: f64) -> Trade {
        Trade {
            entry_id: "L".to_owned(),
            exit_id: "L".to_owned(),
            long: true,
            qty: 1.0,
            entry_price: 100.0,
            entry_bar: 0,
            entry_time_ms: 0,
            exit_price: 100.0,
            exit_bar: 1,
            exit_time_ms: 0,
            pnl,
            entry_value: 100.0,
            commission: entry_commission * 2.0,
            entry_commission,
            runup: 0.0,
            drawdown,
            entry_comment: String::new(),
            exit_comment: String::new(),
        }
    }

    /// Returns a closed long trade with `pnl`, `drawdown`,
    /// `entry_commission` and its best open gain `runup`.
    fn trade_with_runup(pnl: f64, drawdown: f64, entry_commission: f64, runup: f64) -> Trade {
        Trade {
            runup,
            ..trade(pnl, drawdown, entry_commission)
        }
    }

    /// Returns a closed trade with the given profit, entry time (ms) and
    /// entry comment, for the streak, time-pattern and per-signal tests.
    fn scored_trade(pnl: f64, entry_time_ms: i64, comment: &str) -> Trade {
        Trade {
            entry_id: comment.to_owned(),
            exit_id: comment.to_owned(),
            long: true,
            qty: 1.0,
            entry_price: 100.0,
            entry_bar: 0,
            entry_time_ms,
            exit_price: 100.0,
            exit_bar: 1,
            exit_time_ms: entry_time_ms,
            pnl,
            entry_value: 100.0,
            commission: 0.0,
            entry_commission: 0.0,
            runup: 0.0,
            drawdown: 0.0,
            entry_comment: comment.to_owned(),
            exit_comment: String::new(),
        }
    }

    /// Checks every headline metric of two hand-worked long trades.
    #[test]
    fn report_on_a_known_run() {
        // Two long trades: +10 and −4, one contract each.
        let bars = vec![
            bar(0, 100.0, 100.0, 100.0, 100.0),
            bar(1, 100.0, 105.0, 98.0, 104.0),
            bar(2, 110.0, 110.0, 110.0, 110.0),
            bar(3, 110.0, 110.0, 110.0, 110.0),
            bar(4, 106.0, 106.0, 106.0, 106.0),
            bar(5, 106.0, 106.0, 106.0, 106.0),
        ];
        let mut broker = Broker::new(Props {
            initial_capital: 1000.0,
            ..Props::default()
        });
        for (i, x) in bars.iter().enumerate() {
            broker.open_bar(i, x);
            match i {
                0 | 2 => broker.submit(Order::market("L", OrderKind::Entry, true)),
                1 | 3 => broker.submit(Order::market("L", OrderKind::Close, true)),
                _ => {}
            }
            broker.close_bar(x);
        }
        let report = Report::new(&broker, &bars);
        let all = &report.all;
        assert_eq!(all.total_trades, 2);
        assert_eq!(all.net_profit, 6.0);
        assert_eq!(all.net_profit_pct, 0.6);
        assert_eq!(all.gross_profit, 10.0);
        assert_eq!(all.gross_loss, 4.0);
        assert_eq!(all.profit_factor, Some(2.5));
        assert_eq!(all.percent_profitable, Some(50.0));
        assert_eq!(all.avg_trade, Some(3.0));
        assert_eq!(all.largest_win, Some(10.0));
        assert_eq!(all.largest_loss, Some(-4.0));
        assert_eq!(all.largest_win_pct, Some(10.0));
        assert_eq!(all.largest_loss_pct, Some(-4.0 / 110.0 * 100.0));
        assert_eq!(all.win_loss_ratio, Some(2.5));
        assert_eq!(all.avg_bars, Some(1.0));
        assert_eq!(report.long.total_trades, 2);
        assert_eq!(report.short.total_trades, 0);
        assert_eq!(report.short.profit_factor, None);
        assert_eq!(all.max_contracts, 1.0);
        // Equity: 1000, 1004, 1010, 1010, 1006, 1006 → close-to-close DD 4.
        assert_eq!(
            broker.equity,
            vec![1000.0, 1004.0, 1010.0, 1010.0, 1006.0, 1006.0]
        );
        assert_eq!(report.max_drawdown, 4.0);
        assert_eq!(report.max_runup, 10.0);
        // Intrabar, the second trade fell from the 1,010 peak to 1,006.
        assert_eq!(report.max_drawdown_intrabar, 4.0);
        assert!(report.max_runup_intrabar >= 10.0);
        assert!((report.buy_hold_pnl - 60.0).abs() < 1e-9);
        assert!((report.outperformance + 54.0).abs() < 1e-9);
        assert_eq!(report.net_profit_pct_of_largest_loss, Some(150.0));
        assert_eq!(report.return_of_max_drawdown, Some(1.5));
        // The trade-outcome analytics: VaR and CVaR of the trades'
        // returns (+10/100 and −4/110), the equity's close-to-close
        // returns (the first against the capital), the time in market
        // (bars 1 and 3) and the pain and ulcer indexes of the two
        // drawdowns of 4.
        let out = report.outcomes.as_ref().unwrap();
        let trade_tail = out.trade_returns.as_ref().unwrap();
        assert!((trade_tail.var - (-4.0 / 110.0 * 0.95 + 0.10 * 0.05)).abs() < 1e-12);
        assert!((trade_tail.cvar + 4.0 / 110.0).abs() < 1e-12);
        // The six sorted returns are −4/1010, 0, 0, 0, 0.004, 6/1004:
        // the 5th percentile sits at position 0.25, −4/1010 × 0.75.
        assert!((out.equity_returns.var + 3.0 / 1010.0).abs() < 1e-12);
        assert!((out.equity_returns.cvar + 4.0 / 1010.0).abs() < 1e-12);
        assert!((out.time_in_market - 100.0 / 3.0).abs() < 1e-9);
        assert!((out.pain_index - 8.0 / 6.0).abs() < 1e-12);
        let depth: f64 = 4.0 / 1010.0 * 100.0;
        assert!((out.ulcer_index - (2.0 * depth * depth / 6.0).sqrt()).abs() < 1e-12);
        // Margin: one contract × close × 100% on bars 1 and 3.
        assert_eq!(report.max_margin_used, 110.0);
        assert_eq!(report.avg_margin_used, (104.0 + 110.0) / 2.0);
        assert_eq!(report.account_size_required, 4.0 + 110.0);
        let rows = &report.trades;
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[1].number, rows[1].cum_profit), (2, 6.0));
        assert_eq!(report.equity[4].drawdown, 4.0);
        assert_eq!(report.equity[5].buy_hold_equity, 1060.0);
        assert_eq!(report.properties.bars, 6);
        assert_eq!(report.properties.first_trade_time_ms, Some(86_400_000));
        let json = serde_json::to_string(&report).unwrap();
        assert_eq!(serde_json::from_str::<Report>(&json).unwrap(), report);
    }

    /// Checks the streaks of a hand-worked run of wins and losses.
    #[test]
    fn streaks_count_runs_and_amounts() {
        // Win, win, win, loss, loss, win: the longest win run is 3 (+30),
        // the longest loss run is 2 (−12), and the run ends on one win.
        let trades = [
            scored_trade(10.0, 0, "A"),
            scored_trade(10.0, 0, "A"),
            scored_trade(10.0, 0, "A"),
            scored_trade(-6.0, 0, "A"),
            scored_trade(-6.0, 0, "A"),
            scored_trade(10.0, 0, "A"),
        ];
        let refs: Vec<&Trade> = trades.iter().collect();
        let s = streaks(&refs);
        assert_eq!(s.longest_win_count, 3);
        assert_eq!(s.longest_win_amount, 30.0);
        assert_eq!(s.longest_loss_count, 2);
        assert_eq!(s.longest_loss_amount, 12.0);
        assert_eq!(s.current, 1, "the run ends on a single win");
    }

    /// Checks the time patterns bucket trades by entry hour, weekday and
    /// month.
    #[test]
    fn time_patterns_bucket_by_entry_time() {
        // 2026-11-29 08:00 UTC is a Sunday in month 11; two hours later is
        // 10:00 the same day. One win at 08:00, one loss at 10:00.
        let morning = 1_795_939_200_000;
        let trades = [
            scored_trade(10.0, morning, "A"),
            scored_trade(-4.0, morning + 2 * 3_600_000, "A"),
        ];
        let refs: Vec<&Trade> = trades.iter().collect();
        let tp = time_patterns(&refs);
        assert_eq!(tp.hour.len(), 2, "one bucket per entry hour");
        assert_eq!(tp.hour[0].key, 8);
        assert_eq!(tp.hour[0].win_rate, Some(100.0));
        assert_eq!(tp.hour[1].key, 10);
        assert_eq!(tp.hour[1].win_rate, Some(0.0));
        assert_eq!(tp.weekday.len(), 1, "both trades are Sunday");
        assert_eq!(tp.weekday[0].key, 0);
        assert_eq!(tp.weekday[0].trades, 2);
        assert_eq!(tp.month.len(), 1);
        assert_eq!(tp.month[0].key, 11);
        assert_eq!(tp.month[0].net_profit, 6.0);
    }

    /// Checks the per-signal profit and loss breakdown by entry comment.
    #[test]
    fn signals_group_trades_by_comment() {
        let trades = [
            scored_trade(10.0, 0, "breakout"),
            scored_trade(5.0, 0, "breakout"),
            scored_trade(-4.0, 0, "reversal"),
        ];
        let refs: Vec<&Trade> = trades.iter().collect();
        let signals = signals(&refs);
        assert_eq!(signals.len(), 2);
        // Sorted by signal name: "breakout" before "reversal".
        assert_eq!(signals[0].signal, "breakout");
        assert_eq!(signals[0].trades, 2);
        assert_eq!(signals[0].win_rate, Some(100.0));
        assert_eq!(signals[0].net_profit, 15.0);
        assert_eq!(signals[0].gross_profit, 15.0);
        assert_eq!(signals[0].gross_loss, 0.0);
        assert_eq!(signals[1].signal, "reversal");
        assert_eq!(signals[1].trades, 1);
        assert_eq!(signals[1].win_rate, Some(0.0));
        assert_eq!(signals[1].net_profit, -4.0);
        assert_eq!(signals[1].gross_loss, 4.0);
    }

    /// Checks the alternating run-up and drawdown segments of an equity
    /// curve against hand-worked values.
    #[test]
    fn periods_split_the_curve_at_every_extreme() {
        // The same curve as the excursions test: down 2, up 4, down 5, up
        // 6 between its five extremes.
        let times: Vec<i64> = (0..6).collect();
        let curve = [10.0, 8.0, 9.0, 12.0, 7.0, 13.0];
        let ps = periods(&times, &curve, 10.0);
        assert_eq!(ps.len(), 4);
        assert!(!ps[0].up);
        assert_eq!((ps[0].start_bar, ps[0].end_bar, ps[0].bars), (0, 1, 1));
        assert_eq!(ps[0].amount, -2.0);
        assert_eq!(ps[0].amount_pct, -20.0);
        assert!(ps[1].up);
        assert_eq!((ps[1].start_bar, ps[1].end_bar, ps[1].bars), (1, 3, 2));
        assert_eq!(ps[1].amount, 4.0);
        assert!(!ps[2].up);
        assert_eq!((ps[2].start_bar, ps[2].end_bar, ps[2].bars), (3, 4, 1));
        assert_eq!(ps[2].amount, -5.0);
        assert!(ps[3].up);
        assert_eq!((ps[3].start_bar, ps[3].end_bar, ps[3].bars), (4, 5, 1));
        assert_eq!(ps[3].amount, 6.0);
        assert_eq!(ps[3].start_time_ms, 4);
        assert_eq!(ps[3].end_time_ms, 5);
        // A flat curve and a single point have no segments; a rising
        // curve is one run-up anchored at its first bar.
        assert!(periods(&times, &[5.0; 6], 10.0).is_empty());
        assert!(periods(&[0], &[5.0], 10.0).is_empty());
        let rising = periods(&times, &[10.0, 11.0, 12.0, 13.0], 10.0);
        assert_eq!(rising.len(), 1);
        assert!(rising[0].up);
        assert_eq!((rising[0].start_bar, rising[0].end_bar), (0, 3));
        assert_eq!(rising[0].amount, 3.0);
        // A plateau at the peak extends the run-up segment.
        let plateau = periods(&times, &[10.0, 12.0, 12.0, 12.0], 10.0);
        assert_eq!(plateau.len(), 1);
        assert_eq!(plateau[0].end_bar, 3);
    }

    /// Checks drawdown and run-up excursions of a curve.
    #[test]
    fn excursions_find_peak_to_trough() {
        let curve = [10.0, 8.0, 9.0, 12.0, 7.0, 13.0];
        let (dd, avg, len) = excursions(&curve, true);
        assert_eq!(dd, 5.0);
        assert_eq!(avg, Some((2.0 + 5.0) / 2.0));
        // Peak to recovery: 3 bars, then 2.
        assert_eq!(len, Some(2.5));
        let (ru, _, _) = excursions(&curve, false);
        assert_eq!(ru, 6.0);
        assert_eq!(excursions(&[1.0, 2.0, 3.0], true), (0.0, None, None));
    }

    /// Checks that the headline drawdown runs from closed-equity peaks.
    #[test]
    fn max_drawdown_runs_from_closed_equity_peaks() {
        // +100 closed (peak 1,100), then a trade that went 300 under water
        // with 1 of entry commission: 301 from the peak, 27.36% of it.
        let mut broker = Broker::new(Props {
            initial_capital: 1000.0,
            ..Props::default()
        });
        broker.trades = vec![trade(100.0, -20.0, 0.0), trade(-50.0, -300.0, 1.0)];
        let ((dd, pct), _) = trade_excursions(&broker);
        assert_eq!(dd, 301.0);
        assert!((pct - 301.0 / 1100.0 * 100.0).abs() < 1e-9);
    }

    /// Checks the headline run-up runs from the closed-equity trough with
    /// the entry commission counted, TradingView's mirror of its drawdown.
    #[test]
    fn max_runup_runs_from_closed_equity_troughs() {
        // A losing trade first puts the trough 100 under the 1,000
        // capital; the next trade's best point is 50 up, its 2 entry
        // commission counted, so the run-up is 48 from the 900 trough.
        let mut broker = Broker::new(Props {
            initial_capital: 1000.0,
            ..Props::default()
        });
        broker.trades = vec![
            trade(-100.0, 0.0, 0.0),
            trade_with_runup(-50.0, 0.0, 2.0, 50.0),
        ];
        let ((_, _), (runup, pct)) = trade_excursions(&broker);
        assert_eq!(runup, 48.0);
        assert!((pct - 48.0 / 900.0 * 100.0).abs() < 1e-9);
    }

    /// Checks Sharpe and Sortino against hand-worked monthly returns.
    #[test]
    fn sharpe_and_sortino_use_the_risk_free_rate() {
        // Returns 2%, −1%, 3%, 0%: mean 1%; deviations 1, −2, 2, −1 points
        // give the population σ.
        let returns = [0.02, -0.01, 0.03, 0.0];
        let mean = 0.01;
        let sd =
            ((0.01f64.powi(2) + 0.02f64.powi(2) + 0.02f64.powi(2) + 0.01f64.powi(2)) / 4.0).sqrt();
        let (sharpe, sortino) = sharpe_sortino(&returns, 0.0);
        assert!((sharpe.unwrap() - mean / sd).abs() < 1e-12);
        // Downside below 0: only −1% counts → √(0.0001 / 4) = 0.005.
        assert!((sortino.unwrap() - mean / 0.005).abs() < 1e-9);
        let rf = 0.12 / 12.0;
        let (sharpe, _) = sharpe_sortino(&returns, 12.0);
        assert!((sharpe.unwrap() - (mean - rf) / sd).abs() < 1e-12);
        assert_eq!(sharpe_sortino(&[0.01], 2.0), (None, None));
    }

    /// Checks monthly returns from month-end equity.
    #[test]
    fn monthly_returns_take_month_ends() {
        let day = 86_400_000;
        // 1970-01-01, 01-31, 02-01, 02-28, 03-01.
        let times = [0, 30 * day, 31 * day, 58 * day, 59 * day];
        let equity = [100.0, 110.0, 105.0, 99.0, 120.0];
        let returns = monthly_returns(times.into_iter(), &equity);
        assert_eq!(returns.len(), 2);
        assert!((returns[0] - (99.0 / 110.0 - 1.0)).abs() < 1e-12);
        assert!((returns[1] - (120.0 / 99.0 - 1.0)).abs() < 1e-12);
    }
}
