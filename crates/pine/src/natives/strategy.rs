// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! `strategy.*`: orders go to the shared broker emulator
//! (`joseph-backtest`), which fills them the way TradingView's does, and the
//! variables read it back.
//!
//! Ported from OpenTern `crates/pine/src/natives/strategy.rs` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes:
//! - Every call is one [`Command`] for [`Broker::apply`]; the order rules
//!   (a quantity of 0 orders nothing, closing what is not open is ignored,
//!   an exit keeps its trailing stop's progress) live in the broker, shared
//!   with the other script hosts.
//! - `strategy.convert_to_account`/`convert_to_symbol` convert through the
//!   rate the host supplies ([`crate::Host::currency_rate`]) instead of
//!   returning their argument; `strategy.account_currency` is the
//!   declaration's `currency`.
//! - `alert_message`, `alert_profit`, `alert_loss`, `alert_trailing` and
//!   `disable_alert` are kept per order and raise order-fill alerts with
//!   TradingView's `{{strategy.*}}` placeholders and the
//!   `//@strategy_alert_message` annotation ([`fill_alerts`]).
//! - `strategy.opentrades.profit_percent` is the open profit over the
//!   entry value, as the Strategy Report's List of trades shows it, and
//!   the closed-trade drawdowns are positive amounts, as the manual says.
//! - The bar magnifier reads lower-timeframe bars from the host
//!   ([`intrabars`]) instead of being ignored.

use super::{NatDef, arg, bool_or, d, int_or, str_or, tostring};
use crate::bar::{Bar, Timeframe, Unit};
use crate::run::{Alert, AlertKind, G};
use crate::value::{self, V};
use joseph_backtest::{
    Broker, CloseAllArgs, CloseArgs, Command, Direction, EntryArgs, ExitArgs, ExitLeg, Fill,
    LossLimit, OcaType, OrderKind, Props, RISK_MANAGEMENT, RiskHalt, RiskRule,
};
use std::sync::Arc;

/// The result of a built-in.
type R = Result<V, String>;

/// TradingView's message for an order-fill alert when the script has no
/// `//@strategy_alert_message` annotation.
pub(crate) const DEFAULT_ALERT_MESSAGE: &str = "Order {{strategy.order.action}} @ {{strategy.order.contracts}} filled on {{ticker}}. New strategy position is {{strategy.position_size}}";

/// The prefix of the id the broker gives a `strategy.close` fill.
const CLOSE_PREFIX: &str = "Close entry(s) order ";

/// What a placed order says about the alerts its fills raise.
#[derive(Clone, Debug, Default, PartialEq)]
struct OrderAlerts {
    /// The order's id.
    id: String,
    /// The order's kind (with the id, it names the order, as in the broker).
    kind: Option<OrderKind>,
    /// `alert_message`.
    message: String,
    /// `strategy.exit`'s `alert_profit`.
    profit: String,
    /// `strategy.exit`'s `alert_loss`.
    loss: String,
    /// `strategy.exit`'s `alert_trailing`.
    trailing: String,
    /// `disable_alert`.
    disabled: bool,
}

/// A strategy's running state: the broker and what its alerts need.
#[derive(Clone, Debug)]
pub(crate) struct Strategy {
    /// The broker emulator.
    pub broker: Broker,
    /// The alert settings of each order placed, latest placement wins.
    orders: Vec<OrderAlerts>,
    /// The `alert_message` of each `strategy.risk.*` rule that stops
    /// trading, by [`RiskHalt`].
    risk_alerts: [String; 4],
    /// Fills whose alerts have been raised.
    pub alerted: usize,
    /// The fills alerted on earlier ticks of the forming bar (id, price,
    /// quantity), so a tick that fills them again raises nothing new.
    pub forming_alerted: Vec<(String, f64, f64)>,
    /// The message template of order-fill alerts.
    template: Arc<str>,
    /// The account currency (`strategy.account_currency`).
    pub account_currency: String,
    /// `calc_on_every_history_tick`: historical bars run on each tick of
    /// their path.
    pub history_ticks: bool,
    /// A bar is being calculated tick by tick on history.
    pub history_tick: bool,
}

impl Strategy {
    /// Returns the state of a strategy declared with `props` (the
    /// `strategy(...)` arguments) for the symbol in `env`, raising its
    /// order-fill alerts with `template` (the annotation, if any).
    pub(crate) fn new(props: &serde_json::Value, env: &crate::Env, template: Option<&str>) -> Self {
        let props_v = Props::from_json(props, env.mintick, env.mincontract());
        let account_currency = props_v
            .currency
            .clone()
            .unwrap_or_else(|| env.currency.clone());
        Strategy {
            broker: Broker::new(props_v),
            orders: Vec::new(),
            risk_alerts: Default::default(),
            alerted: 0,
            forming_alerted: Vec::new(),
            template: Arc::from(template.unwrap_or(DEFAULT_ALERT_MESSAGE)),
            account_currency,
            history_ticks: props
                .get("calc_on_every_history_tick")
                .and_then(serde_json::Value::as_bool)
                == Some(true),
            history_tick: false,
        }
    }

    /// Returns whether a forming bar's later updates resume the broker's
    /// walk of it (`calc_on_every_tick`, `calc_on_order_fills`, or a
    /// historical bar run tick by tick).
    pub(crate) fn resumes(&self) -> bool {
        let p = &self.broker.props;
        p.calc_on_every_tick || p.calc_on_order_fills || self.history_tick
    }

    /// Returns whether the script runs on every tick, not only on the close.
    pub(crate) fn every_tick(&self) -> bool {
        self.broker.props.calc_on_every_tick || self.history_tick
    }

    /// Records the alert settings of the order `id` of `kind`.
    fn note(&mut self, alerts: OrderAlerts) {
        self.orders
            .retain(|o| !(o.id == alerts.id && o.kind == alerts.kind));
        self.orders.push(alerts);
    }

    /// Drops the alert settings of orders that are neither waiting nor
    /// named by a fill still to alert, so the list stays small.
    fn prune(&mut self) {
        let b = &self.broker;
        let fills = &b.fills[self.alerted.min(b.fills.len())..];
        self.orders.retain(|o| {
            b.pending
                .iter()
                .any(|p| Some(p.kind) == o.kind && p.id == o.id)
                || fills.iter().any(|f| order_id(f) == o.id)
        });
    }

    /// Takes over what an earlier tick `last` of the same forming bar left
    /// for this one: the fills already alerted, and, when the broker
    /// `resumed` from `last`'s, the alert bookkeeping that goes with it.
    pub(crate) fn carry(&mut self, last: &Strategy, resumed: bool) {
        if resumed {
            self.orders.clone_from(&last.orders);
            self.risk_alerts.clone_from(&last.risk_alerts);
            self.alerted = last.alerted;
        }
        self.forming_alerted.clone_from(&last.forming_alerted);
    }
}

/// Returns the id of the order that made `fill` (a `strategy.close` fill
/// carries the broker's "Close entry(s) order …" id).
fn order_id(fill: &Fill) -> &str {
    match fill.kind {
        Some(OrderKind::Close) => fill
            .id
            .strip_prefix(CLOSE_PREFIX)
            .map_or(fill.id.as_str(), |id| if id == "all" { "" } else { id }),
        _ => fill.id.as_str(),
    }
}

/// Returns the strategy, or the error for `strategy.*` in an indicator.
fn st(g: &mut G) -> Result<&mut Strategy, String> {
    g.strategy
        .as_deref_mut()
        .ok_or_else(|| "strategy.* needs strategy(…) instead of indicator(…) at the top.".into())
}

/// Returns the broker, or the error for `strategy.*` in an indicator.
fn broker(g: &mut G) -> Result<&mut Broker, String> {
    st(g).map(|s| &mut s.broker)
}

/// Returns `v` as a number, `None` for `na`.
fn opt(v: &V) -> Option<f64> {
    let f = v.f();
    (!f.is_nan()).then_some(f)
}

/// Returns `f` as a float, `na` when it is NaN.
fn float(f: f64) -> V {
    if f.is_nan() { V::Na } else { V::Float(f) }
}

/// Returns `v` as a float, `na` when there is none.
fn maybe(v: Option<f64>) -> V {
    v.map_or(V::Na, float)
}

/// Returns argument `k` as a string, empty when `na`.
fn text(a: &[V], k: usize) -> String {
    str_or(a, k, "").to_string()
}

/// Returns the direction `strategy.long`/`strategy.short` (or v4's bool).
fn direction(v: &V) -> Result<Direction, String> {
    match v {
        V::Str(s) if s.as_ref() == "long" => Ok(Direction::Long),
        V::Str(s) if s.as_ref() == "short" => Ok(Direction::Short),
        V::Bool(b) => Ok(Direction::from_long(*b)),
        _ => Err("The direction must be strategy.long or strategy.short.".into()),
    }
}

/// Returns the one-cancels-all type `strategy.oca.*`.
fn oca_type(v: &V) -> OcaType {
    match v.as_str() {
        Some("strategy.oca.cancel") => OcaType::Cancel,
        Some("strategy.oca.reduce") => OcaType::Reduce,
        _ => OcaType::None,
    }
}

/// `when = false` (v4 and v5) skips the call.
fn skipped(a: &[V], k: usize) -> bool {
    matches!(arg(a, k), V::Bool(false))
}

/// Returns the loss limit of `strategy.risk.max_drawdown` and
/// `max_intraday_loss`, if the value is given.
fn loss_limit(a: &[V]) -> Option<LossLimit> {
    Some(LossLimit {
        value: opt(arg(a, 0))?,
        percent: str_or(a, 1, "") == "strategy.percent_of_equity",
    })
}

/// Returns a count argument of `strategy.risk.*`, if it is one.
fn count(a: &[V]) -> Option<u32> {
    arg(a, 0).i().and_then(|n| u32::try_from(n).ok())
}

/// `strategy.entry` and `strategy.order`.
fn entry_like(g: &mut G, a: &[V], kind: OrderKind) -> R {
    // id, direction, qty, limit, stop, oca_name, oca_type, comment,
    // alert_message, disable_alert, when
    if skipped(a, 10) {
        return Ok(V::Na);
    }
    let args = EntryArgs {
        id: text(a, 0),
        direction: direction(arg(a, 1))?,
        qty: opt(arg(a, 2)),
        limit: opt(arg(a, 3)),
        stop: opt(arg(a, 4)),
        oca_name: text(a, 5),
        oca_type: oca_type(arg(a, 6)),
        comment: text(a, 7),
    };
    let s = st(g)?;
    s.note(OrderAlerts {
        id: args.id.clone(),
        kind: Some(kind),
        message: text(a, 8),
        disabled: bool_or(a, 9, false),
        ..OrderAlerts::default()
    });
    s.broker.apply(&match kind {
        OrderKind::Order => Command::Order(args),
        _ => Command::Entry(args),
    });
    Ok(V::Na)
}

/// `strategy.exit`.
fn exit(g: &mut G, a: &[V], _: &mut Option<super::Ta>) -> R {
    if skipped(a, 21) {
        return Ok(V::Na);
    }
    let args = ExitArgs {
        id: text(a, 0),
        from_entry: text(a, 1),
        qty: opt(arg(a, 2)),
        qty_percent: opt(arg(a, 3)),
        profit: opt(arg(a, 4)),
        limit: opt(arg(a, 5)),
        loss: opt(arg(a, 6)),
        stop: opt(arg(a, 7)),
        trail_price: opt(arg(a, 8)),
        trail_points: opt(arg(a, 9)),
        trail_offset: opt(arg(a, 10)),
        oca_name: text(a, 11),
        comment: text(a, 12),
        comment_profit: text(a, 13),
        comment_loss: text(a, 14),
        comment_trailing: text(a, 15),
    };
    let s = st(g)?;
    s.note(OrderAlerts {
        id: args.id.clone(),
        kind: Some(OrderKind::Exit),
        message: text(a, 16),
        profit: text(a, 17),
        loss: text(a, 18),
        trailing: text(a, 19),
        disabled: bool_or(a, 20, false),
    });
    s.broker.apply(&Command::Exit(args));
    Ok(V::Na)
}

/// `strategy.close`.
fn close(g: &mut G, a: &[V], _: &mut Option<super::Ta>) -> R {
    // id, comment, qty, qty_percent, alert_message, immediately,
    // disable_alert, when
    if skipped(a, 7) {
        return Ok(V::Na);
    }
    let args = CloseArgs {
        id: text(a, 0),
        comment: text(a, 1),
        qty: opt(arg(a, 2)),
        qty_percent: opt(arg(a, 3)),
        immediately: bool_or(a, 5, false),
    };
    let s = st(g)?;
    s.note(OrderAlerts {
        id: args.id.clone(),
        kind: Some(OrderKind::Close),
        message: text(a, 4),
        disabled: bool_or(a, 6, false),
        ..OrderAlerts::default()
    });
    s.broker.apply(&Command::Close(args));
    Ok(V::Na)
}

/// `strategy.close_all`.
fn close_all(g: &mut G, a: &[V], _: &mut Option<super::Ta>) -> R {
    // comment, alert_message, immediately, disable_alert, when
    if skipped(a, 4) {
        return Ok(V::Na);
    }
    let args = CloseAllArgs {
        comment: text(a, 0),
        immediately: bool_or(a, 2, false),
    };
    let s = st(g)?;
    s.note(OrderAlerts {
        id: String::new(),
        kind: Some(OrderKind::Close),
        message: text(a, 1),
        disabled: bool_or(a, 3, false),
        ..OrderAlerts::default()
    });
    s.broker.apply(&Command::CloseAll(args));
    Ok(V::Na)
}

/// Sets the risk rule `rule`, whose halts raise `alert_message`.
fn risk(g: &mut G, rule: RiskRule, halt: Option<(RiskHalt, String)>) -> R {
    let s = st(g)?;
    if let Some((halt, message)) = halt {
        s.risk_alerts[halt as usize] = message;
    }
    s.broker.apply(&Command::Risk(rule));
    Ok(V::Na)
}

/// Applies `f` to closed trade `trade_num` (argument 0), `na` when there
/// is no such trade.
fn closed(g: &mut G, a: &[V], f: impl Fn(&joseph_backtest::Trade) -> V) -> R {
    let k = int_or(a, 0, -1);
    let b = broker(g)?;
    Ok(usize::try_from(k)
        .ok()
        .and_then(|k| b.trades.get(k))
        .map_or(V::Na, f))
}

/// Applies `f` to open trade `trade_num` (argument 0) with the close and
/// the currency rate, `na` when there is no such trade.
fn open_lot(g: &mut G, a: &[V], f: impl Fn(&joseph_backtest::Lot, f64, f64) -> V) -> R {
    let k = int_or(a, 0, -1);
    let close = g.bar().close;
    let b = broker(g)?;
    let fx = b.fx_rate();
    Ok(usize::try_from(k)
        .ok()
        .and_then(|k| b.lots.get(k))
        .map_or(V::Na, |l| f(l, close, fx)))
}

/// Returns `part` in percent of `whole`, `na` when `whole` is 0.
fn percent(part: f64, whole: f64) -> V {
    if whole == 0.0 {
        V::Na
    } else {
        V::Float(part / whole * 100.0)
    }
}

/// Returns the market position of signed size `size`.
fn market_position(size: f64) -> &'static str {
    if size > 0.0 {
        "long"
    } else if size < 0.0 {
        "short"
    } else {
        "flat"
    }
}

/// Raises the order-fill alerts of the fills made since the last call:
/// one per order, a reversal's two legs together, with the template's
/// `{{strategy.*}}` placeholders filled in, then the plot and price ones
/// (`plots` names the plots).
pub(crate) fn fill_alerts(g: &mut G, plots: &[crate::compile::PlotDef]) {
    let Some(s) = g.strategy.as_deref() else {
        return;
    };
    let b = &s.broker;
    let from = s.alerted.min(b.fills.len());
    if from == b.fills.len() {
        return;
    }
    let new = &b.fills[from..];
    // The position before each new fill.
    let mut pos = b.position_size() - new.iter().map(|f| f.qty).sum::<f64>();
    let before: Vec<f64> = new
        .iter()
        .map(|f| {
            let was = pos;
            pos += f.qty;
            was
        })
        .collect();
    let halt = b.risk.halts.last().copied();
    let tick = g.env.mintick;
    let mut alerts = Vec::new();
    let mut keys = Vec::new();
    for (k, f) in new.iter().enumerate() {
        let i = from + k;
        // A reversal's closing leg is part of its opening leg's order.
        if new[k + 1..].iter().any(|o| o.reversal_close == Some(i)) {
            continue;
        }
        let key = (f.id.clone(), f.price, f.qty);
        if s.forming_alerted.contains(&key) {
            continue;
        }
        keys.push(key);
        let (contracts, was) = match f.reversal_close.filter(|c| *c >= from && *c < i) {
            Some(c) => (f.qty.abs() + b.fills[c].qty.abs(), before[c - from]),
            None => (f.qty.abs(), before[k]),
        };
        let now = before[k] + f.qty;
        let order = s
            .orders
            .iter()
            .find(|o| o.kind == f.kind && o.id == order_id(f));
        if order.is_some_and(|o| o.disabled) {
            continue;
        }
        let message = match (order, f.leg) {
            (Some(o), Some(ExitLeg::Target)) if !o.profit.is_empty() => o.profit.as_str(),
            (Some(o), Some(ExitLeg::Stop)) if !o.loss.is_empty() => o.loss.as_str(),
            (Some(o), Some(ExitLeg::Trail)) if !o.trailing.is_empty() => o.trailing.as_str(),
            (Some(o), _) => o.message.as_str(),
            (None, _) if f.id == RISK_MANAGEMENT => {
                halt.map_or("", |h| s.risk_alerts[h as usize].as_str())
            }
            (None, _) => "",
        };
        let num = |x: f64| value::fmt_num(x);
        let text = s
            .template
            .replace("{{strategy.order.alert_message}}", message)
            .replace(
                "{{strategy.order.action}}",
                if f.qty > 0.0 { "buy" } else { "sell" },
            )
            .replace("{{strategy.order.contracts}}", &num(contracts))
            .replace(
                "{{strategy.order.price}}",
                &tostring(&V::Float(f.price), Some("format.mintick"), tick),
            )
            .replace("{{strategy.order.id}}", &f.id)
            .replace("{{strategy.order.comment}}", &f.comment)
            .replace("{{strategy.market_position}}", market_position(now))
            .replace("{{strategy.market_position_size}}", &num(now.abs()))
            .replace("{{strategy.prev_market_position}}", market_position(was))
            .replace("{{strategy.prev_market_position_size}}", &num(was.abs()))
            .replace("{{strategy.position_size}}", &num(now));
        alerts.push(Alert {
            bar: f.bar,
            time: f.time_ms,
            message: text,
            title: String::new(),
            freq: "all".into(),
            forming: g.forming,
            kind: AlertKind::OrderFill,
        });
    }
    let alerts: Vec<Alert> = alerts
        .into_iter()
        .map(|a| Alert {
            message: super::alert_placeholders(g, &a.message, plots),
            ..a
        })
        .collect();
    let forming = g.forming;
    if let Some(s) = g.strategy.as_deref_mut() {
        s.alerted = s.broker.fills.len();
        if forming {
            s.forming_alerted.extend(keys);
        }
        s.prune();
    }
    for a in alerts {
        g.push_alert(a);
    }
}

/// Returns the lower timeframe the bar magnifier walks for a `chart`
/// timeframe, as TradingView picks it (60 minutes for 1D, 30 for 4h, …),
/// or `None` when the chart is already at one second.
pub(crate) fn magnifier(chart: Timeframe) -> Option<Timeframe> {
    let seconds = u64::from(chart.count)
        * match chart.unit {
            Unit::Second => 1,
            Unit::Minute => 60,
            Unit::Hour => 3_600,
            Unit::Day => 86_400,
            Unit::Week => 7 * 86_400,
            Unit::Month => 30 * 86_400,
        };
    let (count, unit) = match seconds {
        0..=1 => return None,
        2..=59 => (1, Unit::Second),
        60 => (10, Unit::Second),
        61..=300 => (30, Unit::Second),
        301..=600 => (1, Unit::Minute),
        601..=900 => (3, Unit::Minute),
        901..=1_800 => (5, Unit::Minute),
        1_801..=3_600 => (10, Unit::Minute),
        3_601..=14_400 => (30, Unit::Minute),
        14_401..=86_400 => (60, Unit::Minute),
        86_401..=259_200 => (240, Unit::Minute),
        _ => (1, Unit::Day),
    };
    Some(Timeframe::new(count, unit))
}

/// Returns `b` as the broker's bar.
pub(crate) fn bt(b: &Bar) -> joseph_backtest::Bar {
    joseph_backtest::Bar::new(b.time, b.open, b.high, b.low, b.close, b.volume)
}

/// Returns the lower-timeframe bars inside chart bar `b` for the bar
/// magnifier, from the host's `request` feed of the chart symbol. Empty
/// (the standard four-point path) when the magnifier is off or the host
/// hasn't loaded them; then the feed is listed as wanted.
pub(crate) fn intrabars(g: &mut G, b: &Bar) -> Vec<joseph_backtest::Bar> {
    let on = g
        .strategy
        .as_deref()
        .is_some_and(|s| s.broker.props.use_bar_magnifier);
    let Some(tf) = magnifier(g.main_tf).filter(|_| on) else {
        return Vec::new();
    };
    let symbol = g.env.tickerid.clone();
    let Some(lower) = g.env.host.bars(&symbol, tf) else {
        if !g.wanted.iter().any(|(s, t)| *s == symbol && *t == tf) {
            g.wanted.push((symbol, tf));
        }
        return Vec::new();
    };
    let from = b.time.min(g.open_time(b.time));
    let to = g.close_time(b.time).max(b.time + 1);
    let lo = lower.partition_point(|x| x.time < from);
    let hi = lower.partition_point(|x| x.time < to);
    lower[lo..hi.max(lo)].iter().map(bt).collect()
}

/// Sets the broker's rate from the symbol's currency to the account's for
/// bar `b`, from the host. Fails when the currencies differ and the host
/// has no rate.
pub(crate) fn set_rate(g: &mut G, b: &Bar) -> Result<(), String> {
    let Some(s) = g.strategy.as_deref() else {
        return Ok(());
    };
    let from = g.env.currency.as_str();
    let to = s.account_currency.as_str();
    if from.is_empty() || from == to {
        return Ok(());
    }
    let rate = g.env.host.currency_rate(from, to, b.time);
    let Some(rate) = rate.filter(|r| r.is_finite() && *r > 0.0) else {
        return Err(format!(
            "The strategy's account currency is {to}, but the host has no {from} to {to} rate for this bar."
        ));
    };
    if let Some(s) = g.strategy.as_deref_mut() {
        s.broker.set_fx_rate(rate);
    }
    Ok(())
}

/// The parameters of `strategy.entry` and `strategy.order`.
const ENTRY: &[&str] = &[
    "id",
    "direction",
    "qty",
    "limit",
    "stop",
    "oca_name",
    "oca_type",
    "comment",
    "alert_message",
    "disable_alert",
    "when",
];

/// The parameters of `strategy.exit`.
const EXIT: &[&str] = &[
    "id",
    "from_entry",
    "qty",
    "qty_percent",
    "profit",
    "limit",
    "loss",
    "stop",
    "trail_price",
    "trail_points",
    "trail_offset",
    "oca_name",
    "comment",
    "comment_profit",
    "comment_loss",
    "comment_trailing",
    "alert_message",
    "alert_profit",
    "alert_loss",
    "alert_trailing",
    "disable_alert",
    "when",
];

/// Returns the `strategy.*` built-ins: 47 functions and 35 variables (the
/// 14 constants are folded by the compiler).
pub(crate) fn defs() -> Vec<NatDef> {
    let mut v = orders();
    v.extend(variables());
    v.extend(closed_trades());
    v.extend(open_trades());
    v
}

/// The order, risk and conversion functions.
fn orders() -> Vec<NatDef> {
    vec![
        d("strategy.entry", ENTRY, |g, a, _| {
            entry_like(g, a, OrderKind::Entry)
        }),
        d("strategy.order", ENTRY, |g, a, _| {
            entry_like(g, a, OrderKind::Order)
        }),
        d("strategy.exit", EXIT, exit),
        d(
            "strategy.close",
            &[
                "id",
                "comment",
                "qty",
                "qty_percent",
                "alert_message",
                "immediately",
                "disable_alert",
                "when",
            ],
            close,
        ),
        d(
            "strategy.close_all",
            &[
                "comment",
                "alert_message",
                "immediately",
                "disable_alert",
                "when",
            ],
            close_all,
        ),
        d("strategy.cancel", &["id", "when"], |g, a, _| {
            if !skipped(a, 1) {
                let id = text(a, 0);
                broker(g)?.apply(&Command::Cancel { id });
            }
            Ok(V::Na)
        }),
        d("strategy.cancel_all", &["when"], |g, a, _| {
            if !skipped(a, 0) {
                broker(g)?.apply(&Command::CancelAll);
            }
            Ok(V::Na)
        }),
        d("strategy.risk.allow_entry_in", &["value"], |g, a, _| {
            let direction = match arg(a, 0).as_str() {
                Some("strategy.direction.long") => Some(Direction::Long),
                Some("strategy.direction.short") => Some(Direction::Short),
                _ => None,
            };
            risk(g, RiskRule::AllowEntryIn { direction }, None)
        }),
        d(
            "strategy.risk.max_drawdown",
            &["value", "type", "alert_message"],
            |g, a, _| match loss_limit(a) {
                Some(limit) => risk(
                    g,
                    RiskRule::MaxDrawdown { limit },
                    Some((RiskHalt::MaxDrawdown, text(a, 2))),
                ),
                None => st(g).map(|_| V::Na),
            },
        ),
        d(
            "strategy.risk.max_intraday_loss",
            &["value", "type", "alert_message"],
            |g, a, _| match loss_limit(a) {
                Some(limit) => risk(
                    g,
                    RiskRule::MaxIntradayLoss { limit },
                    Some((RiskHalt::MaxIntradayLoss, text(a, 2))),
                ),
                None => st(g).map(|_| V::Na),
            },
        ),
        d(
            "strategy.risk.max_cons_loss_days",
            &["count", "alert_message"],
            |g, a, _| match count(a) {
                Some(count) => risk(
                    g,
                    RiskRule::MaxConsLossDays { count },
                    Some((RiskHalt::MaxConsLossDays, text(a, 1))),
                ),
                None => st(g).map(|_| V::Na),
            },
        ),
        d(
            "strategy.risk.max_intraday_filled_orders",
            &["count", "alert_message"],
            |g, a, _| match count(a) {
                Some(count) => risk(
                    g,
                    RiskRule::MaxIntradayFilledOrders { count },
                    Some((RiskHalt::MaxIntradayFilledOrders, text(a, 1))),
                ),
                None => st(g).map(|_| V::Na),
            },
        ),
        d(
            "strategy.risk.max_position_size",
            &["contracts"],
            |g, a, _| match opt(arg(a, 0)) {
                Some(contracts) => risk(g, RiskRule::MaxPositionSize { contracts }, None),
                None => st(g).map(|_| V::Na),
            },
        ),
        d("strategy.convert_to_account", &["value"], |g, a, _| {
            let x = arg(a, 0).f();
            Ok(float(broker(g)?.convert_to_account(x)))
        }),
        d("strategy.convert_to_symbol", &["value"], |g, a, _| {
            let x = arg(a, 0).f();
            Ok(float(broker(g)?.convert_to_symbol(x)))
        }),
        d("strategy.default_entry_qty", &["fill_price"], |g, a, _| {
            let price = arg(a, 0).f();
            Ok(float(broker(g)?.default_qty(price)))
        }),
    ]
}

/// The variables, read without brackets.
fn variables() -> Vec<NatDef> {
    vec![
        d("strategy.account_currency", &[], |g, _, _| {
            Ok(V::str(st(g)?.account_currency.as_str()))
        }),
        d("strategy.avg_losing_trade", &[], |g, _, _| {
            Ok(maybe(broker(g)?.avg_losing_trade()))
        }),
        d("strategy.avg_losing_trade_percent", &[], |g, _, _| {
            Ok(maybe(broker(g)?.avg_losing_trade_percent()))
        }),
        d("strategy.avg_trade", &[], |g, _, _| {
            Ok(maybe(broker(g)?.avg_trade()))
        }),
        d("strategy.avg_trade_percent", &[], |g, _, _| {
            Ok(maybe(broker(g)?.avg_trade_percent()))
        }),
        d("strategy.avg_winning_trade", &[], |g, _, _| {
            Ok(maybe(broker(g)?.avg_winning_trade()))
        }),
        d("strategy.avg_winning_trade_percent", &[], |g, _, _| {
            Ok(maybe(broker(g)?.avg_winning_trade_percent()))
        }),
        d("strategy.closedtrades", &[], |g, _, _| {
            Ok(V::Int(broker(g)?.trades.len() as i64))
        }),
        // Every closed trade is kept, so the first is always number 0.
        d("strategy.closedtrades.first_index", &[], |g, _, _| {
            st(g).map(|_| V::Int(0))
        }),
        d("strategy.equity", &[], |g, _, _| {
            let c = g.bar().close;
            Ok(float(broker(g)?.equity_at(c)))
        }),
        d("strategy.eventrades", &[], |g, _, _| {
            Ok(V::Int(broker(g)?.even_trades() as i64))
        }),
        d("strategy.grossloss", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.gross_loss()))
        }),
        d("strategy.grossloss_percent", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.gross_loss_percent()))
        }),
        d("strategy.grossprofit", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.gross_profit()))
        }),
        d("strategy.grossprofit_percent", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.gross_profit_percent()))
        }),
        d("strategy.initial_capital", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.props.initial_capital))
        }),
        d("strategy.losstrades", &[], |g, _, _| {
            Ok(V::Int(broker(g)?.losses() as i64))
        }),
        d("strategy.margin_liquidation_price", &[], |g, _, _| {
            Ok(maybe(broker(g)?.liquidation_price()))
        }),
        d("strategy.max_contracts_held_all", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.max_contracts_held_all()))
        }),
        d("strategy.max_contracts_held_long", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.max_contracts_held_long()))
        }),
        d("strategy.max_contracts_held_short", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.max_contracts_held_short()))
        }),
        d("strategy.max_drawdown", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.max_drawdown))
        }),
        d("strategy.max_drawdown_percent", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.max_drawdown_pct))
        }),
        d("strategy.max_runup", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.max_runup))
        }),
        d("strategy.max_runup_percent", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.max_runup_pct))
        }),
        d("strategy.netprofit", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.net_profit))
        }),
        d("strategy.netprofit_percent", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.net_profit_percent()))
        }),
        d("strategy.openprofit", &[], |g, _, _| {
            let c = g.bar().close;
            let b = broker(g)?;
            Ok(float(if b.lots.is_empty() {
                0.0
            } else {
                b.open_profit(c)
            }))
        }),
        d("strategy.openprofit_percent", &[], |g, _, _| {
            let c = g.bar().close;
            let b = broker(g)?;
            Ok(float(if b.lots.is_empty() {
                0.0
            } else {
                b.open_profit_percent(c)
            }))
        }),
        d("strategy.opentrades", &[], |g, _, _| {
            Ok(V::Int(broker(g)?.lots.len() as i64))
        }),
        d("strategy.opentrades.capital_held", &[], |g, _, _| {
            let c = g.bar().close;
            let b = broker(g)?;
            Ok(float(if b.lots.is_empty() {
                0.0
            } else {
                b.capital_held(c)
            }))
        }),
        d("strategy.position_avg_price", &[], |g, _, _| {
            Ok(maybe(broker(g)?.position_avg_price()))
        }),
        d("strategy.position_entry_name", &[], |g, _, _| {
            Ok(V::str(broker(g)?.position_entry_name()))
        }),
        d("strategy.position_size", &[], |g, _, _| {
            Ok(V::Float(broker(g)?.position_size()))
        }),
        d("strategy.wintrades", &[], |g, _, _| {
            Ok(V::Int(broker(g)?.wins() as i64))
        }),
    ]
    .into_iter()
    .map(NatDef::var)
    .collect()
}

/// `strategy.closedtrades.*(trade_num)`.
fn closed_trades() -> Vec<NatDef> {
    const N: &[&str] = &["trade_num"];
    vec![
        d("strategy.closedtrades.entry_price", N, |g, a, _| {
            closed(g, a, |t| V::Float(t.entry_price))
        }),
        d("strategy.closedtrades.exit_price", N, |g, a, _| {
            closed(g, a, |t| V::Float(t.exit_price))
        }),
        d("strategy.closedtrades.entry_bar_index", N, |g, a, _| {
            closed(g, a, |t| V::Int(t.entry_bar as i64))
        }),
        d("strategy.closedtrades.exit_bar_index", N, |g, a, _| {
            closed(g, a, |t| V::Int(t.exit_bar as i64))
        }),
        d("strategy.closedtrades.entry_time", N, |g, a, _| {
            let t = closed(g, a, |t| V::Int(t.entry_time_ms))?;
            Ok(t.i().map_or(V::Na, |t| V::Int(g.open_time(t))))
        }),
        d("strategy.closedtrades.exit_time", N, |g, a, _| {
            let t = closed(g, a, |t| V::Int(t.exit_time_ms))?;
            Ok(t.i().map_or(V::Na, |t| V::Int(g.open_time(t))))
        }),
        d("strategy.closedtrades.entry_id", N, |g, a, _| {
            closed(g, a, |t| V::str(t.entry_id.as_str()))
        }),
        d("strategy.closedtrades.exit_id", N, |g, a, _| {
            closed(g, a, |t| V::str(t.exit_id.as_str()))
        }),
        d("strategy.closedtrades.entry_comment", N, |g, a, _| {
            closed(g, a, |t| V::str(t.entry_comment.as_str()))
        }),
        d("strategy.closedtrades.exit_comment", N, |g, a, _| {
            closed(g, a, |t| V::str(t.exit_comment.as_str()))
        }),
        d("strategy.closedtrades.profit", N, |g, a, _| {
            closed(g, a, |t| V::Float(t.pnl))
        }),
        d("strategy.closedtrades.profit_percent", N, |g, a, _| {
            closed(g, a, |t| V::Float(t.profit_pct()))
        }),
        d("strategy.closedtrades.commission", N, |g, a, _| {
            closed(g, a, |t| V::Float(t.commission))
        }),
        d("strategy.closedtrades.size", N, |g, a, _| {
            closed(g, a, |t| V::Float(t.size()))
        }),
        d("strategy.closedtrades.max_runup", N, |g, a, _| {
            closed(g, a, |t| V::Float(t.runup))
        }),
        d("strategy.closedtrades.max_runup_percent", N, |g, a, _| {
            closed(g, a, |t| V::Float(t.runup_pct()))
        }),
        d("strategy.closedtrades.max_drawdown", N, |g, a, _| {
            closed(g, a, |t| V::Float(-t.drawdown))
        }),
        d(
            "strategy.closedtrades.max_drawdown_percent",
            N,
            |g, a, _| closed(g, a, |t| V::Float(-t.drawdown_pct())),
        ),
    ]
}

/// `strategy.opentrades.*(trade_num)`.
fn open_trades() -> Vec<NatDef> {
    const N: &[&str] = &["trade_num"];
    vec![
        d("strategy.opentrades.entry_price", N, |g, a, _| {
            open_lot(g, a, |l, _, _| V::Float(l.price))
        }),
        d("strategy.opentrades.entry_bar_index", N, |g, a, _| {
            open_lot(g, a, |l, _, _| V::Int(l.bar as i64))
        }),
        d("strategy.opentrades.entry_time", N, |g, a, _| {
            let t = open_lot(g, a, |l, _, _| V::Int(l.time_ms))?;
            Ok(t.i().map_or(V::Na, |t| V::Int(g.open_time(t))))
        }),
        d("strategy.opentrades.entry_id", N, |g, a, _| {
            open_lot(g, a, |l, _, _| V::str(l.id.as_str()))
        }),
        d("strategy.opentrades.entry_comment", N, |g, a, _| {
            open_lot(g, a, |l, _, _| V::str(l.comment.as_str()))
        }),
        d("strategy.opentrades.size", N, |g, a, _| {
            open_lot(g, a, |l, _, _| V::Float(l.size()))
        }),
        d("strategy.opentrades.profit", N, |g, a, _| {
            open_lot(g, a, |l, c, fx| float(l.profit(c, fx)))
        }),
        d("strategy.opentrades.profit_percent", N, |g, a, _| {
            open_lot(g, a, |l, c, fx| percent(l.profit(c, fx), l.entry_value))
        }),
        d("strategy.opentrades.commission", N, |g, a, _| {
            open_lot(g, a, |l, _, _| V::Float(l.commission))
        }),
        d("strategy.opentrades.max_runup", N, |g, a, _| {
            open_lot(g, a, |l, _, fx| V::Float(l.max_runup(fx)))
        }),
        d("strategy.opentrades.max_runup_percent", N, |g, a, _| {
            open_lot(g, a, |l, _, fx| percent(l.max_runup(fx), l.entry_value))
        }),
        d("strategy.opentrades.max_drawdown", N, |g, a, _| {
            open_lot(g, a, |l, _, fx| V::Float(l.max_drawdown(fx)))
        }),
        d("strategy.opentrades.max_drawdown_percent", N, |g, a, _| {
            open_lot(g, a, |l, _, fx| percent(l.max_drawdown(fx), l.entry_value))
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the magnifier's lower timeframes for common charts.
    #[test]
    fn magnifier_timeframes() {
        let tf = |n, u| Timeframe::new(n, u);
        assert_eq!(magnifier(tf(1, Unit::Day)), Some(tf(60, Unit::Minute)));
        assert_eq!(magnifier(tf(4, Unit::Hour)), Some(tf(30, Unit::Minute)));
        assert_eq!(magnifier(tf(1, Unit::Hour)), Some(tf(10, Unit::Minute)));
        assert_eq!(magnifier(tf(1, Unit::Week)), Some(tf(1, Unit::Day)));
        assert_eq!(magnifier(tf(1, Unit::Second)), None);
    }

    /// Checks that a close fill names the order that made it.
    #[test]
    fn close_fills_name_their_order() {
        let fill = |id: &str, kind| Fill {
            bar: 0,
            time_ms: 0,
            price: 1.0,
            qty: 1.0,
            id: id.into(),
            comment: String::new(),
            exit: true,
            reversal_close: None,
            kind,
            leg: None,
            commission: 0.0,
        };
        assert_eq!(
            order_id(&fill("Close entry(s) order L", Some(OrderKind::Close))),
            "L"
        );
        assert_eq!(
            order_id(&fill("Close entry(s) order all", Some(OrderKind::Close))),
            ""
        );
        assert_eq!(order_id(&fill("X", Some(OrderKind::Exit))), "X");
    }
}
