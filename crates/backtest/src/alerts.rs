//! Order-fill alerts: the templated alerts a strategy's fills raise.
//!
//! TradingView raises one alert per order fill, rendered from the
//! script's alert-message template (Pine's `//@strategy_alert_message`
//! annotation, Python's `ALERT_MESSAGE` class attribute, Rust's
//! [`Declaration::alert_message`](joseph_script_sdk) equivalent) with the
//! `{{strategy.*}}` placeholders substituted. The Pine engine keeps its own
//! copy of this logic because its alerts also carry bar-forming state and
//! plot placeholders; this module serves the Python worker and the Rust
//! script SDK so all three languages raise the same messages.

use serde::Serialize;

use crate::{Broker, Command, ExitLeg, Fill, OrderKind, RISK_MANAGEMENT};

/// The alert-message template TradingView uses when a script declares none.
pub const DEFAULT_ALERT_MESSAGE: &str = "Order {{strategy.order.action}} @ {{strategy.order.contracts}} filled on {{ticker}}. New strategy position is {{strategy.position_size}}";

/// The id prefix the broker gives a `strategy.close`/`strategy.close_all`
/// order.
const CLOSE_PREFIX: &str = "Close entry(s) order ";

/// What a placed order says about the alerts its fills raise.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct OrderAlerts {
    /// The order's id.
    pub id: String,
    /// The order's kind (with the id, it names the order, as in the broker).
    pub kind: Option<OrderKind>,
    /// `alert_message`.
    pub message: String,
    /// `strategy.exit`'s `alert_profit`.
    pub profit: String,
    /// `strategy.exit`'s `alert_loss`.
    pub loss: String,
    /// `strategy.exit`'s `alert_trailing`.
    pub trailing: String,
    /// `disable_alert`.
    pub disabled: bool,
}

/// Returns what the order `command` says about the alerts its fills raise,
/// or `None` for the commands that place nothing (the cancels and the
/// risk rules).
///
/// Args:
///     command: The order command about to be placed.
///
/// Returns:
///     The order's alert settings, when it places an order.
pub fn order_alerts_of(command: &Command) -> Option<OrderAlerts> {
    match command {
        Command::Entry(args) => Some(OrderAlerts {
            id: args.id.clone(),
            kind: Some(OrderKind::Entry),
            message: args.alert_message.clone(),
            disabled: args.disable_alert,
            ..OrderAlerts::default()
        }),
        Command::Order(args) => Some(OrderAlerts {
            id: args.id.clone(),
            kind: Some(OrderKind::Order),
            message: args.alert_message.clone(),
            disabled: args.disable_alert,
            ..OrderAlerts::default()
        }),
        Command::Exit(args) => Some(OrderAlerts {
            id: args.id.clone(),
            kind: Some(OrderKind::Exit),
            message: args.alert_message.clone(),
            profit: args.alert_profit.clone(),
            loss: args.alert_loss.clone(),
            trailing: args.alert_trailing.clone(),
            disabled: args.disable_alert,
        }),
        Command::Close(args) => Some(OrderAlerts {
            id: args.id.clone(),
            kind: Some(OrderKind::Close),
            message: args.alert_message.clone(),
            disabled: args.disable_alert,
            ..OrderAlerts::default()
        }),
        Command::CloseAll(args) => Some(OrderAlerts {
            id: String::new(),
            kind: Some(OrderKind::Close),
            message: args.alert_message.clone(),
            disabled: args.disable_alert,
            ..OrderAlerts::default()
        }),
        Command::Cancel { .. } | Command::CancelAll | Command::Risk(_) => None,
    }
}

/// One raised order-fill alert.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FillAlert {
    /// Bar index of the fill.
    pub bar: usize,
    /// Start time of the fill's bar, UTC epoch milliseconds.
    pub time_ms: i64,
    /// The message rendered from the template.
    pub message: String,
}

/// Tracks order-fill alerts across a run: what each placed order says
/// about the alerts its fills raise, and how far the fills were alerted.
#[derive(Clone, Debug)]
pub struct FillAlerts {
    /// The latest alert settings of every order placed and not yet pruned.
    orders: Vec<OrderAlerts>,
    /// How many fills were already alerted.
    alerted: usize,
    /// The alert-message template (with the placeholders).
    template: String,
    /// What `{{ticker}}` resolves to: the instrument's ticker.
    ticker: String,
}

impl FillAlerts {
    /// Returns a tracker rendering `template` (TradingView's default when
    /// `None`) with `{{ticker}}` resolving to `ticker`.
    pub fn new(template: Option<&str>, ticker: &str) -> Self {
        Self {
            orders: Vec::new(),
            alerted: 0,
            template: template.unwrap_or(DEFAULT_ALERT_MESSAGE).to_owned(),
            ticker: ticker.to_owned(),
        }
    }

    /// Sets the message template and the ticker `{{ticker}}` resolves to.
    pub fn configure(&mut self, template: Option<&str>, ticker: &str) {
        self.template = template.unwrap_or(DEFAULT_ALERT_MESSAGE).to_owned();
        self.ticker = ticker.to_owned();
    }

    /// Records what the order `alerts` says about the alerts its fills
    /// raise; the latest placement of an order wins, as in TradingView.
    pub fn note(&mut self, alerts: OrderAlerts) {
        self.orders
            .retain(|o| !(o.id == alerts.id && o.kind == alerts.kind));
        self.orders.push(alerts);
    }

    /// Returns the alerts of the fills made since the previous call and
    /// advances the alerted watermark.
    ///
    /// A reversal's closing leg is part of its opening leg's order, so a
    /// reversal raises one alert; an order with `disable_alert` raises
    /// none; an exit leg fills with the leg's message when one was set.
    /// A fill a risk rule forced renders the template (the hosts carry no
    /// risk-rule alert messages).
    pub fn fill_alerts(&mut self, broker: &Broker) -> Vec<FillAlert> {
        let from = self.alerted.min(broker.fills.len());
        if from == broker.fills.len() {
            return Vec::new();
        }
        let new = &broker.fills[from..];
        // The position before each new fill.
        let mut pos = broker.position_size() - new.iter().map(|f| f.qty).sum::<f64>();
        let before: Vec<f64> = new
            .iter()
            .map(|f| {
                let was = pos;
                pos += f.qty;
                was
            })
            .collect();
        let tick = broker.props.mintick;
        let mut alerts = Vec::new();
        for (k, f) in new.iter().enumerate() {
            let i = from + k;
            // A reversal's closing leg is part of its opening leg's order.
            if new[k + 1..].iter().any(|o| o.reversal_close == Some(i)) {
                continue;
            }
            let (contracts, was) = match f.reversal_close.filter(|c| *c >= from && *c < i) {
                Some(c) => (f.qty.abs() + broker.fills[c].qty.abs(), before[c - from]),
                None => (f.qty.abs(), before[k]),
            };
            let now = before[k] + f.qty;
            let order = self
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
                // A risk-rule forced fill: the hosts carry no risk-rule
                // alert messages, so the template's default renders.
                (None, _) if f.id == RISK_MANAGEMENT => "",
                (None, _) => "",
            };
            let text = self
                .template
                .replace("{{strategy.order.alert_message}}", message)
                .replace(
                    "{{strategy.order.action}}",
                    if f.qty > 0.0 { "buy" } else { "sell" },
                )
                .replace("{{strategy.order.contracts}}", &fmt_num(contracts))
                .replace("{{strategy.order.price}}", &fmt_price(f.price, tick))
                .replace("{{strategy.order.id}}", &f.id)
                .replace("{{strategy.order.comment}}", &f.comment)
                .replace("{{strategy.market_position}}", market_position(now))
                .replace("{{strategy.market_position_size}}", &fmt_num(now.abs()))
                .replace("{{strategy.prev_market_position}}", market_position(was))
                .replace(
                    "{{strategy.prev_market_position_size}}",
                    &fmt_num(was.abs()),
                )
                .replace("{{strategy.position_size}}", &fmt_num(now))
                .replace("{{ticker}}", &self.ticker);
            alerts.push(FillAlert {
                bar: f.bar,
                time_ms: f.time_ms,
                message: text,
            });
        }
        self.alerted = broker.fills.len();
        self.prune(broker);
        alerts
    }

    /// Drops the alert settings of orders that are neither waiting nor
    /// named by a fill still to alert, so the list stays small.
    fn prune(&mut self, broker: &Broker) {
        let fills = &broker.fills[self.alerted.min(broker.fills.len())..];
        self.orders.retain(|o| {
            broker
                .pending
                .iter()
                .any(|p| Some(p.kind) == o.kind && p.id == o.id)
                || fills.iter().any(|f| order_id(f) == o.id)
        });
    }
}

/// Returns the order id a fill names: a close fill names the entry it
/// closed (`""` for `close_all`), everything else names itself.
fn order_id(fill: &Fill) -> &str {
    match fill.kind {
        Some(OrderKind::Close) => {
            fill.id
                .strip_prefix(CLOSE_PREFIX)
                .map_or(fill.id.as_str(), |id| if id == "all" { "" } else { id })
        }
        _ => fill.id.as_str(),
    }
}

/// Returns the position word `size` renders to.
fn market_position(size: f64) -> &'static str {
    if size > 0.0 {
        "long"
    } else if size < 0.0 {
        "short"
    } else {
        "flat"
    }
}

/// Formats a number the way Pine's `str.tostring` does without a format:
/// whole numbers without decimals, others with up to 8 decimals.
fn fmt_num(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if f == f.trunc() && f.abs() < 1e15 {
        return format!("{}", f as i64);
    }
    let s = format!("{f:.8}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    // A tiny negative rounds to 0, not -0.
    if s == "-0" { "0".into() } else { s.to_string() }
}

/// Returns the decimal places `tick` has, up to 12.
fn decimals_of(tick: f64) -> usize {
    let mut d = 0;
    let mut t = tick;
    while d < 12 && (t - t.round()).abs() > 1e-9 {
        t *= 10.0;
        d += 1;
    }
    d
}

/// Formats `price` on the instrument's tick grid the way Pine's
/// `format.mintick` does, rounding halves up.
fn fmt_price(price: f64, mintick: f64) -> String {
    let dec = decimals_of(mintick);
    format!("{:.*}", dec, (price / mintick + 0.5).floor() * mintick)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Lot, Order, Props};

    /// Returns a broker with the default props.
    fn broker() -> Broker {
        Broker::new(Props::default())
    }

    /// Returns a buy fill of `qty` at 100 on bar `bar`.
    fn buy(qty: f64, bar: usize, id: &str, kind: OrderKind) -> Fill {
        Fill {
            bar,
            time_ms: 1_000 * bar as i64,
            price: 100.0,
            qty,
            id: id.to_owned(),
            comment: String::new(),
            exit: false,
            reversal_close: None,
            kind: Some(kind),
            leg: None,
            commission: 0.0,
        }
    }

    /// Returns the lot a fill of `qty` contracts leaves open.
    fn lot_of(fill: &Fill, qty: f64) -> Lot {
        Lot {
            id: fill.id.clone(),
            long: qty > 0.0,
            qty: qty.abs(),
            orig_qty: qty.abs(),
            price: fill.price,
            bar: fill.bar,
            time_ms: fill.time_ms,
            commission: 0.0,
            entry_value: qty.abs() * fill.price,
            comment: fill.comment.clone(),
            hi: fill.price,
            lo: fill.price,
        }
    }

    /// Returns the tracker rendering `template` with ticker `TICK`.
    fn tracker(template: Option<&str>) -> FillAlerts {
        FillAlerts::new(template, "TICK")
    }

    #[test]
    fn the_default_template_renders_a_fill() {
        let mut b = broker();
        let fill = buy(2.0, 3, "L", OrderKind::Entry);
        b.lots.push(lot_of(&fill, 2.0));
        b.fills.push(fill);
        let mut alerts = tracker(None);
        let raised = alerts.fill_alerts(&b);
        assert_eq!(
            raised[0].message,
            "Order buy @ 2 filled on TICK. New strategy position is 2"
        );
        assert_eq!(raised[0].bar, 3);
        assert_eq!(raised[0].time_ms, 3_000);
        // The watermark advanced: no fill alerts the second time.
        assert!(alerts.fill_alerts(&b).is_empty());
    }

    #[test]
    fn the_latest_placement_of_an_order_wins() {
        let mut b = broker();
        b.fills.push(buy(1.0, 0, "L", OrderKind::Entry));
        let mut alerts = tracker(Some("{{strategy.order.alert_message}}"));
        alerts.note(OrderAlerts {
            id: "L".into(),
            kind: Some(OrderKind::Entry),
            message: "first".into(),
            ..OrderAlerts::default()
        });
        alerts.note(OrderAlerts {
            id: "L".into(),
            kind: Some(OrderKind::Entry),
            message: "second".into(),
            ..OrderAlerts::default()
        });
        assert_eq!(alerts.fill_alerts(&b)[0].message, "second");
    }

    #[test]
    fn a_disabled_order_raises_no_alert() {
        let mut b = broker();
        b.fills.push(buy(1.0, 0, "L", OrderKind::Entry));
        let mut alerts = tracker(Some("{{strategy.order.alert_message}}"));
        alerts.note(OrderAlerts {
            id: "L".into(),
            kind: Some(OrderKind::Entry),
            message: "go long".into(),
            disabled: true,
            ..OrderAlerts::default()
        });
        assert!(alerts.fill_alerts(&b).is_empty());
    }

    #[test]
    fn a_reversal_raises_one_alert_for_both_legs() {
        let mut b = broker();
        // Long 2 reverses to short 1: the closing leg sells 2, the
        // opening leg sells 1 and points at the closing leg.
        b.fills.push(buy(-2.0, 0, "S", OrderKind::Entry));
        let mut opening = buy(-1.0, 1, "S", OrderKind::Entry);
        opening.reversal_close = Some(0);
        b.fills.push(opening.clone());
        b.lots.push(lot_of(&opening, -1.0));
        let mut alerts = tracker(Some(
            "{{strategy.order.action}} {{strategy.order.contracts}} {{strategy.prev_market_position}}>{{strategy.market_position}}",
        ));
        alerts.note(OrderAlerts {
            id: "S".into(),
            kind: Some(OrderKind::Entry),
            message: "rev".into(),
            ..OrderAlerts::default()
        });
        let raised = alerts.fill_alerts(&b);
        assert_eq!(raised.len(), 1);
        assert_eq!(raised[0].message, "sell 3 long>short");
    }

    #[test]
    fn an_exit_leg_fills_with_its_own_message() {
        let mut b = broker();
        let mut fill = buy(-1.0, 2, "X", OrderKind::Exit);
        fill.leg = Some(ExitLeg::Target);
        b.fills.push(fill);
        let mut alerts = tracker(Some("{{strategy.order.alert_message}}"));
        alerts.note(OrderAlerts {
            id: "X".into(),
            kind: Some(OrderKind::Exit),
            message: "out".into(),
            profit: "took profit".into(),
            loss: "stopped".into(),
            trailing: "trailed".into(),
            ..OrderAlerts::default()
        });
        assert_eq!(alerts.fill_alerts(&b)[0].message, "took profit");
    }

    #[test]
    fn a_close_fill_names_the_entry_it_closed() {
        let mut b = broker();
        // The close fill's own id names the entry it closed; the order
        // lookup strips the broker's close prefix.
        b.fills.push(Fill {
            kind: Some(OrderKind::Close),
            id: "Close entry(s) order L".into(),
            ..buy(-1.0, 1, "", OrderKind::Close)
        });
        let mut alerts = tracker(Some("{{strategy.order.id}}"));
        alerts.note(OrderAlerts {
            id: "L".into(),
            kind: Some(OrderKind::Close),
            message: "flat".into(),
            ..OrderAlerts::default()
        });
        assert_eq!(alerts.fill_alerts(&b)[0].message, "Close entry(s) order L");
    }

    #[test]
    fn a_risk_forced_fill_renders_the_template() {
        let mut b = broker();
        b.fills.push(Fill {
            id: RISK_MANAGEMENT.to_owned(),
            kind: None,
            ..buy(-1.0, 1, "", OrderKind::Close)
        });
        let mut alerts = tracker(None);
        let raised = alerts.fill_alerts(&b);
        assert_eq!(
            raised[0].message,
            "Order sell @ 1 filled on TICK. New strategy position is 0"
        );
    }

    #[test]
    fn prices_render_on_the_tick_grid() {
        assert_eq!(fmt_price(100.0, 0.01), "100.00");
        assert_eq!(fmt_price(100.005, 0.01), "100.01");
        assert_eq!(fmt_price(0.5, 0.25), "0.50");
        assert_eq!(fmt_num(2.0), "2");
        assert_eq!(fmt_num(2.5), "2.5");
        assert_eq!(fmt_num(-0.000000001), "0");
    }

    #[test]
    fn an_order_with_no_settings_renders_the_default() {
        let mut b = broker();
        b.fills.push(buy(1.0, 0, "L", OrderKind::Entry));
        let mut alerts = tracker(Some("msg={{strategy.order.alert_message}}"));
        // No order was noted: the alert message placeholder renders empty.
        assert_eq!(alerts.fill_alerts(&b)[0].message, "msg=");
    }

    #[test]
    fn prune_keeps_pending_orders_and_drops_filled_ones() {
        let mut b = broker();
        b.fills.push(buy(1.0, 0, "L", OrderKind::Entry));
        let mut alerts = tracker(None);
        alerts.note(OrderAlerts {
            id: "L".into(),
            kind: Some(OrderKind::Entry),
            ..OrderAlerts::default()
        });
        alerts.note(OrderAlerts {
            id: "W".into(),
            kind: Some(OrderKind::Entry),
            ..OrderAlerts::default()
        });
        alerts.fill_alerts(&b);
        // "L" filled and alerted; "W" is neither pending nor filled.
        assert!(alerts.orders.is_empty());
        // A pending order survives the prune.
        b.pending.push(Order::market("P", OrderKind::Entry, true));
        alerts.note(OrderAlerts {
            id: "P".into(),
            kind: Some(OrderKind::Entry),
            ..OrderAlerts::default()
        });
        alerts.fill_alerts(&b);
        assert_eq!(alerts.orders.len(), 1);
    }

    #[test]
    fn configure_switches_the_template_and_ticker() {
        let mut b = broker();
        b.fills.push(buy(1.0, 0, "L", OrderKind::Entry));
        let mut alerts = tracker(None);
        alerts.configure(Some("on {{ticker}}"), "OTHER");
        assert_eq!(alerts.fill_alerts(&b)[0].message, "on OTHER");
    }
}
