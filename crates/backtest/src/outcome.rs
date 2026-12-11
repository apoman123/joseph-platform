// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! What a strategy run returns, whichever language the strategy is written
//! in: the Strategy Report contract, and the summary fields every script
//! result carries.
//!
//! Pine strategies, Python and Rust SDK strategies all run on [`Broker`],
//! and their hosts build the result from it with the functions here, so
//! the same orders give the same report, fills, trades, metrics and
//! activation orders in either Market service:
//!
//! - [`StrategyReport`] is the Strategy Report contract: the [`Report`]
//!   (every tab), the broker's fills and the orders still waiting. Results
//!   carry it as `strategy`.
//! - [`Summary`] holds the older, flatter result fields (`fills`, `trades`,
//!   `orders`, `position_size`, `equity_curve`, `metrics`), derived from the
//!   same broker. Strategy activations read `orders` and `position_size`.

use crate::bar::Bar;
use crate::broker::Broker;
use crate::ledger::Fill;
use crate::order::{Order, OrderKind};
use crate::report::{Report, ReportContext};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// The Strategy Report contract: the report with its fills and the orders
/// still waiting after the last bar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrategyReport {
    /// The Strategy Report: every tab, the List of trades and the equity
    /// series.
    pub report: Report,
    /// Every fill in order, for chart marks.
    pub fills: Vec<Fill>,
    /// The orders still waiting to fill.
    pub pending: Vec<Order>,
}

impl StrategyReport {
    /// Returns the report of `broker` after running on `bars` (oldest
    /// first), with the host's `context` on the Properties tab.
    pub fn new(broker: &Broker, bars: &[Bar], context: &ReportContext) -> Self {
        Self {
            report: Report::with_context(broker, bars, context),
            fills: broker.fills.clone(),
            pending: broker.pending.clone(),
        }
    }
}

/// The side of a summary fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillSide {
    /// Bought.
    Buy,
    /// Sold.
    Sell,
}

/// What a summary fill did to the position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillEffect {
    /// Opened or added to a position.
    Entry,
    /// Closed or reduced a position.
    Exit,
    /// The opening leg of a reversal.
    Reversal,
}

/// One broker fill in the result's `fills` shape.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SimulatedFill {
    /// Start of the bar the fill happened on.
    pub time_ms: i64,
    /// Buy or sell.
    pub side: FillSide,
    /// Contracts filled, above zero.
    pub quantity: f64,
    /// Fill price, slippage included.
    pub price: f64,
    /// Commission charged on the fill.
    pub fee: f64,
    /// What the fill did to the position.
    pub effect: FillEffect,
}

/// A trade in the result's `trades` shape: closed, or open at the end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RoundTrip {
    /// `LONG` or `SHORT`.
    pub direction: String,
    /// Start of the entry's bar.
    pub entry_time_ms: i64,
    /// Start of the exit's bar; `None` while open.
    pub exit_time_ms: Option<i64>,
    /// Contracts.
    pub quantity: f64,
    /// Entry price.
    pub entry_price: f64,
    /// Exit price; `None` while open.
    pub exit_price: Option<f64>,
    /// Commission of the entry and, once closed, the exit.
    pub fees: f64,
    /// Net profit after commission; `None` while open.
    pub pnl: Option<f64>,
    /// Net profit in percent of the entry value; `None` while open.
    pub return_pct: Option<f64>,
}

/// What a waiting market order asks an activation to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderAction {
    /// Buy (an entry or order going long).
    Long,
    /// Sell (an entry or order going short).
    Short,
    /// Close (`close` or `close_all`).
    Close,
}

/// A market order waiting after the last closed bar, in the result's
/// `orders` shape: what strategy activations turn into signals.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignalOrder {
    /// Start of the last bar, which queued the order.
    pub time_ms: i64,
    /// What the order does.
    pub action: OrderAction,
    /// Contracts (the default size when the order gave none); 0 for a
    /// close.
    pub quantity: f64,
    /// The last close, the planned entry price.
    pub reference: f64,
    /// Protective stop the script gave the entry, if any.
    pub stop: Option<f64>,
    /// Profit target the script gave the entry, if any.
    pub target: Option<f64>,
    /// The order's comment, or its id.
    pub comment: String,
    /// Always `pending`.
    pub status: String,
    /// Always `None`: the order has not filled.
    pub fill_time_ms: Option<i64>,
}

/// One point of the result's `equity_curve`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurvePoint {
    /// Start of the bar.
    pub time_ms: i64,
    /// Equity at the bar's close.
    pub value: f64,
    /// Always `None`: the curve has no per-point colour.
    pub color: Option<String>,
}

/// Protective levels a script gave an entry with the SDKs' `entry(side,
/// quantity, stop=, target=)`. They are not orders: they travel with the
/// activation's entry signal, which the execution engine protects with
/// venue-held stop-loss and take-profit orders.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Protection {
    /// Index of the bar the entry was placed on.
    pub bar: usize,
    /// The entry's id (`long` or `short`).
    pub id: String,
    /// Protective stop.
    #[serde(default)]
    pub stop: Option<f64>,
    /// Profit target.
    #[serde(default)]
    pub target: Option<f64>,
}

/// The last bar a result's orders were queued on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LastBar {
    /// Its index.
    pub index: usize,
    /// Its start time.
    pub time_ms: i64,
    /// Its close.
    pub close: f64,
    /// Whether it is still forming (a live bar): then no orders are
    /// reported.
    pub forming: bool,
}

/// The result fields every strategy run fills from its broker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// Every fill.
    pub fills: Vec<SimulatedFill>,
    /// Closed trades, then open ones.
    pub trades: Vec<RoundTrip>,
    /// Market orders waiting after the last closed bar.
    pub orders: Vec<SignalOrder>,
    /// The signed position after the last bar.
    pub position_size: f64,
    /// Equity at each bar's close.
    pub equity_curve: Vec<CurvePoint>,
    /// Headline numbers: the report's top level and All tab by field name,
    /// plus `initial_equity`, `final_equity`, `return_pct`, `fill_count`,
    /// `fees`, `trade_count`, `win_rate_pct` and `unfilled_intents`.
    pub metrics: BTreeMap<String, f64>,
}

/// Returns the finite numbers of the report's top level and of its All
/// tab (`net_profit`, `max_drawdown`, `sharpe`, …) by field name; a name in
/// both keeps the top level's.
pub fn report_metrics(report: &StrategyReport) -> BTreeMap<String, f64> {
    let mut metrics = BTreeMap::new();
    let Ok(value) = serde_json::to_value(&report.report) else {
        return metrics;
    };
    for section in [&value, &value["all"]] {
        for (key, value) in section.as_object().into_iter().flatten() {
            if let Some(number) = value.as_f64().filter(|n| n.is_finite()) {
                metrics.entry(key.clone()).or_insert(number);
            }
        }
    }
    metrics
}

/// Returns the signed position from `fills`, 0 when it is within 1e-12 of
/// flat.
fn position_of(fills: &[Fill]) -> f64 {
    let position: f64 = fills.iter().map(|fill| fill.qty).sum();
    if position.abs() < 1e-12 {
        0.0
    } else {
        position
    }
}

/// Returns `fill` in the summary shape.
fn simulated(fill: &Fill) -> SimulatedFill {
    SimulatedFill {
        time_ms: fill.time_ms,
        side: if fill.qty > 0.0 {
            FillSide::Buy
        } else {
            FillSide::Sell
        },
        quantity: fill.qty.abs(),
        price: fill.price,
        fee: fill.commission,
        effect: if fill.exit {
            FillEffect::Exit
        } else if fill.reversal_close.is_some() {
            FillEffect::Reversal
        } else {
            FillEffect::Entry
        },
    }
}

/// Returns the closed trades, then the open ones, of `broker`.
fn round_trips(broker: &Broker) -> Vec<RoundTrip> {
    let side = |long: bool| if long { "LONG" } else { "SHORT" }.to_owned();
    let closed = broker.trades.iter().map(|trade| RoundTrip {
        direction: side(trade.long),
        entry_time_ms: trade.entry_time_ms,
        exit_time_ms: Some(trade.exit_time_ms),
        quantity: trade.qty,
        entry_price: trade.entry_price,
        exit_price: Some(trade.exit_price),
        fees: trade.commission,
        pnl: Some(trade.pnl),
        return_pct: Some(trade.profit_pct()),
    });
    let open = broker.lots.iter().map(|lot| RoundTrip {
        direction: side(lot.long),
        entry_time_ms: lot.time_ms,
        exit_time_ms: None,
        quantity: lot.qty,
        entry_price: lot.price,
        exit_price: None,
        fees: lot.commission,
        pnl: None,
        return_pct: None,
    });
    closed.chain(open).collect()
}

/// Returns the market orders of `pending` as activation orders queued on
/// `last`, with the `protections` given on that bar. Limit and stop orders
/// and exits stay in the report only: activations forward market orders.
fn signal_orders(
    broker: &Broker,
    pending: &[Order],
    last: LastBar,
    protections: &[Protection],
) -> Vec<SignalOrder> {
    if last.forming || !(last.close.is_finite() && last.close > 0.0) {
        return Vec::new();
    }
    pending
        .iter()
        .filter(|order| order.limit.is_none() && order.stop.is_none())
        .filter_map(|order| {
            let entry = matches!(order.kind, OrderKind::Entry | OrderKind::Order);
            let action = match order.kind {
                OrderKind::Entry | OrderKind::Order if order.long => OrderAction::Long,
                OrderKind::Entry | OrderKind::Order => OrderAction::Short,
                OrderKind::Close => OrderAction::Close,
                OrderKind::Exit => return None,
            };
            let quantity = if entry {
                order.qty.unwrap_or_else(|| broker.default_qty(last.close))
            } else {
                order.qty.unwrap_or(0.0)
            };
            let quantity = if quantity.is_finite() {
                quantity.abs()
            } else {
                0.0
            };
            let protection = protections
                .iter()
                .rev()
                .find(|p| entry && p.bar == last.index && p.id == order.id);
            let comment = [order.comment.as_str(), order.id.as_str()]
                .into_iter()
                .find(|text| !text.is_empty())
                .unwrap_or_default();
            Some(SignalOrder {
                time_ms: last.time_ms,
                action,
                quantity,
                reference: last.close,
                stop: protection.and_then(|p| p.stop),
                target: protection.and_then(|p| p.target),
                comment: comment.chars().take(120).collect(),
                status: "pending".to_owned(),
                fill_time_ms: None,
            })
        })
        .collect()
}

/// Returns the summary fields of a run whose broker is `broker` and whose
/// report is `report`; `last` is the bar the run ended on (`None` without
/// bars) and `protections` the entries' protective levels.
pub fn summarize(
    broker: &Broker,
    report: &StrategyReport,
    last: Option<LastBar>,
    protections: &[Protection],
) -> Summary {
    let fills: Vec<SimulatedFill> = report.fills.iter().map(simulated).collect();
    let equity_curve: Vec<CurvePoint> = report
        .report
        .equity
        .iter()
        .filter(|point| point.equity.is_finite())
        .map(|point| CurvePoint {
            time_ms: point.time_ms,
            value: point.equity,
            color: None,
        })
        .collect();
    let mut metrics = report_metrics(report);
    let initial = broker.props.initial_capital;
    let last_equity = equity_curve.last().map_or(initial, |point| point.value);
    let all = &report.report.all;
    let fees: f64 = fills.iter().map(|fill| fill.fee).sum();
    for (key, value) in [
        ("initial_equity", initial),
        ("final_equity", last_equity),
        ("return_pct", (last_equity / initial - 1.0) * 100.0),
        ("fill_count", fills.len() as f64),
        ("fees", fees),
        ("trade_count", all.total_trades as f64),
        ("win_rate_pct", all.percent_profitable.unwrap_or(0.0)),
        ("unfilled_intents", report.pending.len() as f64),
    ] {
        if value.is_finite() {
            metrics.entry(key.to_owned()).or_insert(value);
        }
    }
    let orders = match last {
        Some(last) => signal_orders(broker, &report.pending, last, protections),
        None => Vec::new(),
    };
    Summary {
        fills,
        trades: round_trips(broker),
        orders,
        position_size: position_of(&report.fills),
        equity_curve,
        metrics,
    }
}

impl Summary {
    /// Returns the summary as a JSON object, ready to merge into a result.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bar::BarInput;
    use crate::order::Direction;
    use crate::props::Props;
    use crate::strategy::{CloseAllArgs, Command, EntryArgs};

    /// Returns rising bars.
    fn bars() -> Vec<Bar> {
        (0..5)
            .map(|i| {
                let price = 100.0 + f64::from(i) * 2.0;
                Bar::new(
                    i64::from(i) * 60_000,
                    price,
                    price + 1.0,
                    price - 1.0,
                    price + 1.0,
                    1.0,
                )
            })
            .collect()
    }

    /// Checks fills, trades, metrics and the activation orders of a run
    /// that leaves an entry waiting.
    #[test]
    fn summaries_follow_the_broker() {
        let props = Props {
            initial_capital: 1_000.0,
            commission_value: 0.1,
            ..Props::default()
        };
        let inputs: Vec<BarInput> = bars().into_iter().map(BarInput::from).collect();
        let ran = crate::run(props, &inputs, |ctx| match ctx.index() {
            0 => ctx.send(Command::Entry(
                EntryArgs::new("long", Direction::Long).qty(2.0),
            )),
            2 => ctx.send(Command::CloseAll(CloseAllArgs::default())),
            4 => ctx.send(Command::Entry(EntryArgs::new("short", Direction::Short))),
            _ => {}
        });
        let report = StrategyReport::new(&ran.broker, &bars(), &ReportContext::default());
        let last = LastBar {
            index: 4,
            time_ms: 240_000,
            close: 109.0,
            forming: false,
        };
        let protections = [Protection {
            bar: 4,
            id: "short".into(),
            stop: Some(115.0),
            target: None,
        }];
        let summary = summarize(&ran.broker, &report, Some(last), &protections);
        assert_eq!(summary.fills.len(), 2);
        assert_eq!(summary.fills[0].side, FillSide::Buy);
        assert_eq!(summary.fills[0].price, 102.0);
        assert!((summary.fills[0].fee - 2.0 * 102.0 * 0.001).abs() < 1e-12);
        assert_eq!(summary.fills[1].effect, FillEffect::Exit);
        assert_eq!(summary.trades.len(), 1);
        assert_eq!(summary.trades[0].pnl, Some(ran.broker.trades[0].pnl));
        assert_eq!(summary.position_size, 0.0);
        assert_eq!(summary.equity_curve.len(), 5);
        assert_eq!(summary.metrics["trade_count"], 1.0);
        assert_eq!(summary.metrics["unfilled_intents"], 1.0);
        assert_eq!(summary.metrics["initial_equity"], 1_000.0);
        assert_eq!(summary.orders.len(), 1);
        let order = &summary.orders[0];
        assert_eq!(order.action, OrderAction::Short);
        assert_eq!((order.quantity, order.stop), (1.0, Some(115.0)));
        assert_eq!((order.time_ms, order.reference), (240_000, 109.0));
        let forming = LastBar {
            forming: true,
            ..last
        };
        assert!(
            summarize(&ran.broker, &report, Some(forming), &[])
                .orders
                .is_empty()
        );
    }
}
