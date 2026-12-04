// SPDX-License-Identifier: AGPL-3.0-only
//! The per-bar view a script reads from and publishes through.
//!
//! [`Context`] mirrors the Python runner's `ctx`: closed-bar history without
//! look-ahead, inputs, the filter snapshot, plots and alert events.
//! [`StrategyContext`] adds the simulated account and order intents, so only
//! strategies can queue orders.

use crate::account::Account;
use crate::declare::{Inputs, MAX_NAME_CHARS};
use crate::wire::{
    AlertEvent, Bar, EquityPoint, GuestInput, Metrics, Order, OrderAction, OrderStatus,
    PlotDisplay, PlotPoint, PlotSeries, PlotStyle, PlotStyling, RunResult, Severity,
};
use crate::{Role, ScriptError};
use joseph_indicators::PriceSource;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};

/// Most plot series one run may publish.
pub const MAX_PLOTS: usize = 64;

/// Alert events kept per run; older events are dropped first.
pub const ALERT_LIMIT: usize = 2_000;

/// Largest magnitude a plot value may have.
pub const MAX_PLOT_VALUE: f64 = 1e15;

/// Longest alert message, in characters.
pub const MAX_ALERT_MESSAGE_CHARS: usize = 500;

/// Longest order comment, in characters.
pub const MAX_COMMENT_CHARS: usize = 120;

/// Longest lookback of [`Context::sma`].
pub const MAX_SMA_LENGTH: usize = 2_000;

/// Default plot color, the chart's blue information color.
pub const DEFAULT_COLOR: &str = "#5cb8e6";

/// Presentation options of [`Context::plot_with`].
#[derive(Clone, Debug, PartialEq)]
pub struct Plot {
    /// CSS hex color (`#rgb`, `#rrggbb` or `#rrggbbaa`).
    pub color: String,
    /// Draw style.
    pub style: PlotStyle,
    /// Pixel width, one through five.
    pub width: u8,
    /// Display offset in bars, from -500 through 500.
    pub offset: i32,
    /// Whether the series is drawn or only listed.
    pub display: PlotDisplay,
}

impl Default for Plot {
    /// Returns a two-pixel blue line without offset.
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR.to_owned(),
            style: PlotStyle::Line,
            width: 2,
            offset: 0,
            display: PlotDisplay::All,
        }
    }
}

impl Plot {
    /// Returns the default options drawn in `color`.
    pub fn color(color: impl Into<String>) -> Self {
        Self {
            color: color.into(),
            ..Self::default()
        }
    }

    /// Returns these options with draw `style`.
    pub fn style(mut self, style: PlotStyle) -> Self {
        self.style = style;
        self
    }

    /// Returns these options with pixel `width`.
    pub fn width(mut self, width: u8) -> Self {
        self.width = width;
        self
    }

    /// Returns these options shifted by `offset` bars.
    pub fn offset(mut self, offset: i32) -> Self {
        self.offset = offset;
        self
    }

    /// Returns these options with `display` mode.
    pub fn display(mut self, display: PlotDisplay) -> Self {
        self.display = display;
        self
    }
}

/// Returns whether `color` is a `#rgb`, `#rrggbb` or `#rrggbbaa` hex color.
fn is_hex_color(color: &str) -> bool {
    color.strip_prefix('#').is_some_and(|digits| {
        matches!(digits.len(), 3 | 6 | 8) && digits.chars().all(|digit| digit.is_ascii_hexdigit())
    })
}

/// Closed-bar history, inputs and the visual and alert API of one run.
#[derive(Debug)]
pub struct Context {
    /// Role of the running script.
    role: Role,
    /// Every bar of the run; only `..=cursor` is visible.
    bars: Vec<Bar>,
    /// Number of visible bars.
    visible: usize,
    /// Resolved input values.
    inputs: Inputs,
    /// Canonical instrument being evaluated.
    instrument_id: String,
    /// Source resolution.
    timeframe: String,
    /// Filter market snapshot.
    snapshot: Map<String, Value>,
    /// Plot series in first-plotted order.
    plots: Vec<PlotSeries>,
    /// Presentation of each plot series.
    plot_styles: BTreeMap<String, PlotStyling>,
    /// Alert events, oldest first.
    alerts: Vec<AlertEvent>,
    /// Simulated account; idle for roles other than strategy.
    pub(crate) account: Account,
    /// Marked equity after each bar.
    equity_curve: Vec<EquityPoint>,
    /// Highest marked equity so far.
    peak: f64,
    /// Largest drawdown so far, in percent.
    drawdown_pct: f64,
}

impl Context {
    /// Returns a context for `role` over the bars of `input` with `inputs`,
    /// before any bar is visible.
    pub(crate) fn new(role: Role, inputs: Inputs, input: GuestInput) -> Self {
        let account = Account::new(input.simulation);
        let peak = account.cash;
        Self {
            role,
            bars: input.bars,
            visible: 0,
            inputs,
            instrument_id: input.instrument_id,
            timeframe: input.timeframe,
            snapshot: input.snapshot,
            plots: Vec::new(),
            plot_styles: BTreeMap::new(),
            alerts: Vec::new(),
            account,
            equity_curve: Vec::new(),
            peak,
            drawdown_pct: 0.0,
        }
    }

    /// Returns the number of bars in the run.
    pub fn total_bars(&self) -> usize {
        self.bars.len()
    }

    /// Fills pending strategy intents at the next bar's open and makes that
    /// bar visible; returns false when every bar is already visible.
    pub(crate) fn advance(&mut self) -> bool {
        let Some(bar) = self.bars.get(self.visible) else {
            return false;
        };
        self.account.advance(bar);
        self.visible += 1;
        true
    }

    /// Records the marked equity and drawdown after the current bar.
    pub(crate) fn mark(&mut self) -> Result<(), ScriptError> {
        let bar = self.bar();
        let (time_ms, close) = (bar.time_ms, bar.close);
        let value = self.account.equity_at(close);
        if !value.is_finite() {
            return Err(ScriptError::InvalidOutput(
                "simulated account value is not finite".to_owned(),
            ));
        }
        self.peak = self.peak.max(value);
        let drawdown = if self.peak > 0.0 {
            (self.peak - value) / self.peak * 100.0
        } else {
            0.0
        };
        self.drawdown_pct = self.drawdown_pct.max(drawdown);
        self.equity_curve.push(EquityPoint { time_ms, value });
        Ok(())
    }

    /// Returns the role of the running script.
    pub fn role(&self) -> Role {
        self.role
    }

    /// Returns the current bar.
    ///
    /// # Panics
    ///
    /// Panics when no bar is visible, which only happens in
    /// [`crate::Filter::matches`] of a snapshot-only scan; use
    /// [`Context::last_bar`] there.
    pub fn bar(&self) -> &Bar {
        self.last_bar()
            .expect("a bar is visible while on_bar runs; snapshot-only filters use last_bar")
    }

    /// Returns the current bar, or `None` before the first bar.
    pub fn last_bar(&self) -> Option<&Bar> {
        self.history().last()
    }

    /// Returns the visible bars, oldest first, through the current bar.
    pub fn history(&self) -> &[Bar] {
        &self.bars[..self.visible]
    }

    /// Returns the zero-based index of the current bar, or `None` before
    /// the first bar.
    pub fn bar_index(&self) -> Option<usize> {
        self.visible.checked_sub(1)
    }

    /// Returns whether the current bar is the first one.
    pub fn is_first(&self) -> bool {
        self.visible == 1
    }

    /// Returns whether the current bar is the last bar of the run.
    pub fn is_last(&self) -> bool {
        self.visible == self.bars.len()
    }

    /// Returns whether the current bar is closed and confirmed.
    pub fn is_confirmed(&self) -> bool {
        self.last_bar().is_some_and(|bar| bar.is_final)
    }

    /// Returns the canonical instrument id.
    pub fn instrument_id(&self) -> &str {
        &self.instrument_id
    }

    /// Returns the source resolution, such as "1h".
    pub fn timeframe(&self) -> &str {
        &self.timeframe
    }

    /// Returns the filter's market snapshot; empty for other roles.
    pub fn snapshot(&self) -> &Map<String, Value> {
        &self.snapshot
    }

    /// Returns snapshot field `key` as a number, reading decimal strings;
    /// `None` when absent, null or not numeric.
    pub fn snapshot_number(&self, key: &str) -> Option<f64> {
        match self.snapshot.get(key)? {
            Value::Number(number) => number.as_f64(),
            Value::String(text) => text.parse().ok(),
            _ => None,
        }
        .filter(|value: &f64| value.is_finite())
    }

    /// Returns the resolved inputs of the run.
    pub fn inputs(&self) -> &Inputs {
        &self.inputs
    }

    /// Returns price `source` over the visible history, oldest first.
    pub fn series(&self, source: PriceSource) -> Vec<f64> {
        self.history().iter().map(|bar| bar.price(source)).collect()
    }

    /// Returns the simple average of `source` over the last `length` bars,
    /// or `None` while fewer bars are visible; `length` must be 1 through
    /// [`MAX_SMA_LENGTH`].
    pub fn sma(&self, source: PriceSource, length: usize) -> Result<Option<f64>, ScriptError> {
        if !(1..=MAX_SMA_LENGTH).contains(&length) {
            return Err(ScriptError::InvalidOutput(format!(
                "sma length must be between 1 and {MAX_SMA_LENGTH}"
            )));
        }
        let history = self.history();
        if history.len() < length {
            return Ok(None);
        }
        let sum: f64 = history[history.len() - length..]
            .iter()
            .map(|bar| bar.price(source))
            .sum();
        Ok(Some(sum / length as f64))
    }

    /// Plots `value` on the current bar in series `name` with default
    /// options; `None` and `NaN` leave a gap.
    pub fn plot(&mut self, name: &str, value: impl Into<Option<f64>>) -> Result<(), ScriptError> {
        self.plot_with(name, value, &Plot::default())
    }

    /// Plots `value` on the current bar in series `name` drawn with
    /// `options`; `None` and `NaN` leave a gap and a repeated call on the
    /// same bar replaces the point.
    pub fn plot_with(
        &mut self,
        name: &str,
        value: impl Into<Option<f64>>,
        options: &Plot,
    ) -> Result<(), ScriptError> {
        let invalid = |reason: &str| Err(ScriptError::InvalidOutput(reason.to_owned()));
        let index = self.plots.iter().position(|plot| plot.name == name);
        if name.is_empty()
            || name.chars().count() > MAX_NAME_CHARS
            || (index.is_none() && self.plots.len() >= MAX_PLOTS)
        {
            return invalid("plots need a name of 1 to 64 characters and at most 64 series");
        }
        let value = value.into().filter(|value| !value.is_nan());
        if value.is_some_and(|value| !value.is_finite() || value.abs() > MAX_PLOT_VALUE) {
            return invalid("plot values must be finite and bounded");
        }
        if !is_hex_color(&options.color)
            || !(1..=5).contains(&options.width)
            || !(-500..=500).contains(&options.offset)
        {
            return invalid("invalid plot color, width or offset");
        }
        self.plot_styles.insert(
            name.to_owned(),
            PlotStyling {
                color: options.color.clone(),
                style: options.style,
                width: options.width,
                offset: options.offset,
                display: (options.display != PlotDisplay::All).then_some(options.display),
            },
        );
        let point = PlotPoint {
            time_ms: self.bar().time_ms,
            value,
            color: options.color.clone(),
        };
        let index = index.unwrap_or_else(|| {
            self.plots.push(PlotSeries {
                name: name.to_owned(),
                points: Vec::new(),
            });
            self.plots.len() - 1
        });
        let points = &mut self.plots[index].points;
        match points.last_mut() {
            Some(last) if last.time_ms == point.time_ms => *last = point,
            _ => points.push(point),
        }
        Ok(())
    }

    /// Records alert `message` under condition `name` with `severity` on the
    /// current bar. Provisional bars are ignored; a repeated condition on
    /// the same bar replaces the earlier event; beyond [`ALERT_LIMIT`]
    /// events the oldest are dropped. Filters cannot alert.
    pub fn alert(
        &mut self,
        message: &str,
        name: &str,
        severity: Severity,
    ) -> Result<(), ScriptError> {
        if self.role == Role::Filter {
            return Err(ScriptError::RoleViolation {
                role: self.role,
                action: "publish alerts",
            });
        }
        let message_chars = message.chars().count();
        let name_chars = name.chars().count();
        if !(1..=MAX_ALERT_MESSAGE_CHARS).contains(&message_chars)
            || !(1..=MAX_NAME_CHARS).contains(&name_chars)
        {
            return Err(ScriptError::InvalidOutput(
                "alerts need a message of 1 to 500 and a name of 1 to 64 characters".to_owned(),
            ));
        }
        let bar = self.bar();
        if !bar.is_final {
            return Ok(());
        }
        let event = AlertEvent {
            name: name.to_owned(),
            message: message.to_owned(),
            time_ms: bar.time_ms,
            severity,
        };
        match self.alerts.last_mut() {
            Some(last) if last.name == event.name && last.time_ms == event.time_ms => *last = event,
            _ => {
                self.alerts.push(event);
                if self.alerts.len() > ALERT_LIMIT {
                    self.alerts.remove(0);
                }
            }
        }
        Ok(())
    }

    /// Records alert `message` under condition `title` with `severity` when
    /// `condition` holds, like [`Context::alert`].
    pub fn alert_condition(
        &mut self,
        condition: bool,
        title: &str,
        message: &str,
        severity: Severity,
    ) -> Result<(), ScriptError> {
        if condition {
            self.alert(message, title, severity)
        } else {
            Ok(())
        }
    }

    /// Returns the run's outputs, with `matched` and `unavailable` for a
    /// filter decision.
    pub(crate) fn finish(self, matched: Option<bool>, unavailable: Option<String>) -> RunResult {
        let initial_equity = self.account.initial_equity();
        let final_equity = match self.last_bar() {
            Some(bar) => self.account.equity_at(bar.close),
            None => self.account.cash,
        };
        let strategy = self.role == Role::Strategy;
        let metrics = Metrics {
            initial_equity,
            final_equity,
            net_profit: final_equity - initial_equity,
            return_pct: (final_equity / initial_equity - 1.0) * 100.0,
            max_drawdown_pct: self.drawdown_pct,
            fill_count: self.account.fills.len() as u64,
            fees: self.account.fills.iter().map(|fill| fill.fee).sum(),
            unfilled_intents: self.account.unfilled_intents(),
            rejected_orders: self.account.rejected_orders,
        };
        RunResult {
            plots: self.plots,
            plot_styles: self.plot_styles,
            alerts: self.alerts,
            orders: if strategy {
                self.account.orders
            } else {
                Vec::new()
            },
            fills: self.account.fills,
            position_size: self.account.position_size,
            equity_curve: if strategy {
                self.equity_curve
            } else {
                Vec::new()
            },
            metrics,
            matched,
            unavailable,
        }
    }
}

/// Direction of a strategy entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    /// Hold a long position.
    Long,
    /// Hold a short position.
    Short,
}

/// A strategy entry intent with optional protective levels.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Direction.
    pub side: Side,
    /// Positive base-asset quantity, at most one billion.
    pub quantity: f64,
    /// Protective stop: below the close for a long, above it for a short.
    pub stop: Option<f64>,
    /// Profit target: above the close for a long, below it for a short.
    pub target: Option<f64>,
    /// Plain-text reason, at most 120 characters.
    pub comment: String,
}

impl Entry {
    /// Returns a long entry of `quantity` without levels.
    pub fn long(quantity: f64) -> Self {
        Self::new(Side::Long, quantity)
    }

    /// Returns a short entry of `quantity` without levels.
    pub fn short(quantity: f64) -> Self {
        Self::new(Side::Short, quantity)
    }

    /// Returns an entry to `side` of `quantity` without levels.
    pub fn new(side: Side, quantity: f64) -> Self {
        Self {
            side,
            quantity,
            stop: None,
            target: None,
            comment: String::new(),
        }
    }

    /// Returns this entry with protective `stop`.
    pub fn stop(mut self, stop: f64) -> Self {
        self.stop = Some(stop);
        self
    }

    /// Returns this entry with profit `target`.
    pub fn target(mut self, target: f64) -> Self {
        self.target = Some(target);
        self
    }

    /// Returns this entry with the reason `comment`.
    pub fn comment(mut self, comment: impl Into<String>) -> Self {
        self.comment = comment.into();
        self
    }
}

/// A [`Context`] with the simulated account and order intents.
///
/// Intents fill at the next bar's open. Live activations forward entries
/// with their stop and target to the execution engine, which applies the
/// risk gateway; scripts never place broker orders.
#[derive(Debug)]
pub struct StrategyContext {
    /// The shared context.
    context: Context,
}

impl StrategyContext {
    /// Wraps `context` for a strategy run.
    pub(crate) fn new(context: Context) -> Self {
        Self { context }
    }

    /// Returns the wrapped context.
    pub(crate) fn into_inner(self) -> Context {
        self.context
    }

    /// Returns the signed simulated position.
    pub fn position_size(&self) -> f64 {
        self.context.account.position_size
    }

    /// Returns the protective stop of the open position, if any.
    pub fn position_stop(&self) -> Option<f64> {
        self.context.account.position_stop
    }

    /// Returns the profit target of the open position, if any.
    pub fn position_target(&self) -> Option<f64> {
        self.context.account.position_target
    }

    /// Returns the simulated quote-asset cash.
    pub fn cash(&self) -> f64 {
        self.context.account.cash
    }

    /// Returns cash plus the position marked at the current close.
    pub fn equity(&self) -> f64 {
        let close = self.context.last_bar().map_or(0.0, |bar| bar.close);
        self.context.account.equity_at(close)
    }

    /// Queues a `side` entry of `quantity` for the next bar's open.
    pub fn entry(&mut self, side: Side, quantity: f64) -> Result<(), ScriptError> {
        self.entry_with(Entry::new(side, quantity))
    }

    /// Queues `entry` for the next bar's open, replacing this bar's
    /// earlier intent; levels must lie on the protective side of the close.
    pub fn entry_with(&mut self, entry: Entry) -> Result<(), ScriptError> {
        if !entry.quantity.is_finite() || entry.quantity <= 0.0 || entry.quantity > 1e9 {
            return Err(ScriptError::InvalidOutput(
                "quantity must be finite and positive".to_owned(),
            ));
        }
        let close = self.context.bar().close;
        let direction = match entry.side {
            Side::Long => 1.0,
            Side::Short => -1.0,
        };
        for (name, level, toward) in [
            ("stop", entry.stop, -direction),
            ("target", entry.target, direction),
        ] {
            let Some(level) = level else { continue };
            if !level.is_finite() || level <= 0.0 {
                return Err(ScriptError::InvalidOutput(format!(
                    "{name} must be a finite positive price"
                )));
            }
            if (level - close) * toward <= 0.0 {
                return Err(ScriptError::InvalidOutput(format!(
                    "{name} is on the wrong side of the close for this entry"
                )));
            }
        }
        let action = match entry.side {
            Side::Long => OrderAction::Long,
            Side::Short => OrderAction::Short,
        };
        self.queue(
            action,
            entry.quantity,
            entry.stop,
            entry.target,
            entry.comment,
        )
    }

    /// Queues closing the position on the next bar's open with the reason
    /// `comment`.
    pub fn close(&mut self, comment: &str) -> Result<(), ScriptError> {
        self.queue(OrderAction::Close, 0.0, None, None, comment.to_owned())
    }

    /// Withdraws the intent queued on the current bar; returns whether there
    /// was one. Its order is reported as cancelled.
    pub fn cancel(&mut self) -> bool {
        let time_ms = self.context.bar().time_ms;
        self.context.account.cancel(time_ms)
    }

    /// Records an `action` order of `quantity` with `stop`, `target` and
    /// `comment` on the current bar.
    fn queue(
        &mut self,
        action: OrderAction,
        quantity: f64,
        stop: Option<f64>,
        target: Option<f64>,
        comment: String,
    ) -> Result<(), ScriptError> {
        if comment.chars().count() > MAX_COMMENT_CHARS {
            return Err(ScriptError::InvalidOutput(
                "order comments are limited to 120 characters".to_owned(),
            ));
        }
        let bar = self.context.bar();
        let order = Order {
            time_ms: bar.time_ms,
            action,
            reference: bar.close,
            quantity,
            stop,
            target,
            comment,
            status: OrderStatus::Pending,
            fill_time_ms: None,
        };
        self.context.account.queue(order);
        Ok(())
    }
}

impl Deref for StrategyContext {
    type Target = Context;

    /// Returns the shared context.
    fn deref(&self) -> &Context {
        &self.context
    }
}

impl DerefMut for StrategyContext {
    /// Returns the shared context mutably.
    fn deref_mut(&mut self) -> &mut Context {
        &mut self.context
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Declaration;

    /// Returns a context for `role` over four rising bars, the last one
    /// provisional, before any bar is visible.
    fn context(role: Role) -> Context {
        let mut bars: Vec<Bar> = (0..4)
            .map(|index| {
                let price = 10.0 + index as f64;
                Bar::new(
                    index * 60_000,
                    price,
                    price + 1.0,
                    price - 1.0,
                    price,
                    100.0,
                )
            })
            .collect();
        bars[3].is_final = false;
        let input = GuestInput {
            abi: crate::ABI_VERSION,
            role,
            params: Map::new(),
            bars,
            instrument_id: "test:spot:AAA".into(),
            timeframe: "1m".into(),
            snapshot: Map::new(),
            simulation: crate::wire::Simulation::default(),
        };
        let inputs = Inputs::resolve(&Declaration::new("t"), &Map::new()).expect("no inputs");
        Context::new(role, inputs, input)
    }

    /// Checks that history grows one bar at a time and never shows a later
    /// bar, and that averages wait for a full window.
    #[test]
    fn history_hides_future_bars() {
        let mut ctx = context(Role::Indicator);
        assert!(ctx.last_bar().is_none());
        assert!(ctx.advance());
        assert!(ctx.is_first());
        assert_eq!(ctx.history().len(), 1);
        assert_eq!(ctx.sma(PriceSource::Close, 2), Ok(None));
        assert!(ctx.advance());
        assert_eq!(ctx.sma(PriceSource::Close, 2), Ok(Some(10.5)));
        assert_eq!(ctx.series(PriceSource::High), vec![11.0, 12.0]);
        assert!(ctx.sma(PriceSource::Close, 0).is_err());
        assert!(ctx.advance() && ctx.advance());
        assert!(ctx.is_last() && !ctx.is_confirmed());
        assert!(!ctx.advance());
    }

    /// Checks plot replacement on one bar, gaps and bound checks.
    #[test]
    fn plots_replace_points_and_check_bounds() {
        let mut ctx = context(Role::Indicator);
        ctx.advance();
        ctx.plot("A", 1.0).expect("valid");
        ctx.plot("A", 2.0).expect("valid");
        ctx.advance();
        ctx.plot_with("A", f64::NAN, &Plot::color("#fff").style(PlotStyle::Step))
            .expect("valid");
        let result = ctx.finish(None, None);
        let points = &result.plots[0].points;
        assert_eq!(points.len(), 2);
        assert_eq!((points[0].value, points[1].value), (Some(2.0), None));
        assert_eq!(result.plot_styles["A"].style, PlotStyle::Step);
        let mut ctx = context(Role::Indicator);
        ctx.advance();
        assert!(ctx.plot("", 1.0).is_err());
        assert!(ctx.plot("B", f64::INFINITY).is_err());
        assert!(ctx.plot_with("B", 1.0, &Plot::color("blue")).is_err());
        for index in 0..MAX_PLOTS {
            ctx.plot(&format!("p{index}"), 1.0)
                .expect("within the limit");
        }
        assert!(ctx.plot("overflow", 1.0).is_err());
    }

    /// Checks that alerts skip provisional bars, replace same-bar repeats
    /// and are refused to filters.
    #[test]
    fn alerts_follow_confirmed_bar_rules() {
        let mut ctx = context(Role::Alert);
        ctx.advance();
        ctx.alert("first", "a", Severity::Info).expect("valid");
        ctx.alert("again", "a", Severity::Warning).expect("valid");
        ctx.alert_condition(false, "b", "never", Severity::Info)
            .expect("valid");
        ctx.advance();
        ctx.advance();
        ctx.advance();
        ctx.alert("provisional", "a", Severity::Info)
            .expect("ignored");
        assert!(ctx.alert("", "a", Severity::Info).is_err());
        let result = ctx.finish(None, None);
        assert_eq!(result.alerts.len(), 1);
        assert_eq!(result.alerts[0].message, "again");
        let mut filter = context(Role::Filter);
        filter.advance();
        assert!(matches!(
            filter.alert("x", "a", Severity::Info),
            Err(ScriptError::RoleViolation { .. })
        ));
    }

    /// Checks entry validation, replacement, cancellation and fills.
    #[test]
    fn strategy_intents_validate_and_fill() {
        let mut ctx = StrategyContext::new(context(Role::Strategy));
        ctx.advance();
        assert!(ctx.entry(Side::Long, 0.0).is_err());
        assert!(ctx.entry_with(Entry::long(1.0).stop(12.0)).is_err());
        assert!(ctx.entry_with(Entry::short(1.0).target(11.0)).is_err());
        ctx.entry_with(Entry::long(1.0).stop(9.0).target(12.0).comment("go"))
            .expect("valid");
        ctx.mark().expect("finite");
        ctx.advance();
        assert_eq!(ctx.position_size(), 1.0);
        assert_eq!(ctx.position_stop(), Some(9.0));
        ctx.close("done").expect("valid");
        assert!(ctx.cancel());
        ctx.mark().expect("finite");
        ctx.advance();
        assert_eq!(ctx.position_size(), 1.0);
        ctx.mark().expect("finite");
        let result = ctx.into_inner().finish(None, None);
        assert_eq!(result.orders.len(), 2);
        assert_eq!(result.orders[1].status, OrderStatus::Cancelled);
        assert_eq!(result.fills.len(), 1);
        assert_eq!(result.equity_curve.len(), 3);
        assert_eq!(result.metrics.fill_count, 1);
    }
}
