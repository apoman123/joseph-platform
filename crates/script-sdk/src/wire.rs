// SPDX-License-Identifier: MIT
//! JSON documents exchanged between the host and a guest script.
//!
//! The host writes one [`GuestInput`] into guest memory and reads back one
//! [`GuestOutput`]. Record shapes follow the Python runner's result (plots,
//! alerts, orders, fills, equity curve and metrics), so both languages feed
//! the same `ScriptResult` contract. Every document carries the ABI version.

use crate::{Declaration, ErrorKind, Role};
use joseph_backtest::{Backtest, RunSettings};
use joseph_indicators::PriceSource;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// One closed (or, for a chart indicator's last bar, still-forming) bar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    /// Inclusive bar start in UTC epoch milliseconds.
    pub time_ms: i64,
    /// Exclusive bar end in UTC epoch milliseconds, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<i64>,
    /// Opening price.
    pub open: f64,
    /// Highest price.
    pub high: f64,
    /// Lowest price.
    pub low: f64,
    /// Closing or latest price.
    pub close: f64,
    /// Traded base volume.
    pub volume: f64,
    /// Whether the bar has closed and is confirmed.
    #[serde(default = "default_true")]
    pub is_final: bool,
    /// Quote-asset turnover, when the source publishes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_turnover: Option<f64>,
    /// Number of trades, when the source publishes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trade_count: Option<f64>,
    /// Taker buy volume, when the source publishes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taker_buy_volume: Option<f64>,
}

/// Returns true, the default of [`Bar::is_final`].
fn default_true() -> bool {
    true
}

impl Bar {
    /// Returns a final bar starting at `time_ms` with the given OHLCV values
    /// and no optional fields.
    pub fn new(time_ms: i64, open: f64, high: f64, low: f64, close: f64, volume: f64) -> Self {
        Self {
            time_ms,
            end_ms: None,
            open,
            high,
            low,
            close,
            volume,
            is_final: true,
            quote_turnover: None,
            trade_count: None,
            taker_buy_volume: None,
        }
    }

    /// Returns this bar in the shape the built-in indicators consume.
    pub fn to_indicator_bar(&self) -> joseph_indicators::Bar {
        joseph_indicators::Bar::new(
            self.time_ms,
            self.open,
            self.high,
            self.low,
            self.close,
            self.volume,
        )
    }

    /// Returns the value of price `source` on this bar.
    pub fn price(&self, source: PriceSource) -> f64 {
        source.of(&self.to_indicator_bar())
    }
}

/// Settings of the simulated strategy account.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Simulation {
    /// Starting quote-asset cash.
    #[serde(default = "default_equity")]
    pub initial_equity: f64,
    /// Per-fill commission in basis points.
    #[serde(default)]
    pub commission_bps: f64,
    /// Adverse per-fill price adjustment in basis points.
    #[serde(default)]
    pub slippage_bps: f64,
}

/// Returns the default starting equity, ten thousand.
fn default_equity() -> f64 {
    10_000.0
}

impl Default for Simulation {
    /// Returns ten thousand of cash with no commission or slippage.
    fn default() -> Self {
        Self {
            initial_equity: default_equity(),
            commission_bps: 0.0,
            slippage_bps: 0.0,
        }
    }
}

/// The run request the host writes into guest memory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GuestInput {
    /// ABI version the host speaks; must equal [`crate::ABI_VERSION`].
    pub abi: u32,
    /// Role the job runs; must equal the exported script's role.
    pub role: Role,
    /// Input values overriding the declared defaults.
    #[serde(default)]
    pub params: Map<String, Value>,
    /// Bars in time order, oldest first.
    #[serde(default)]
    pub bars: Vec<Bar>,
    /// Strategies: the bar magnifier's lower-timeframe bars inside each
    /// chart bar, aligned with `bars`; empty where the host fetched none
    /// or the run did not declare `use_bar_magnifier`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub intrabars: Vec<Vec<Bar>>,
    /// Additional series the script declared with `Declaration::request`,
    /// by alias; the host fetches them before the run and the script reads
    /// them with [`crate::Context::request`]. Empty where the script
    /// declares no requests.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_series: BTreeMap<String, Vec<Bar>>,
    /// Calendar periods the script declared, by period; each bar's
    /// `[start, next start]` bounds in milliseconds, computed by the host.
    /// Empty where the script declares no periods.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub periods: BTreeMap<String, Vec<(i64, i64)>>,
    /// Canonical instrument being evaluated.
    #[serde(default)]
    pub instrument_id: String,
    /// Source resolution, such as "1h".
    #[serde(default)]
    pub timeframe: String,
    /// Filters: the instrument's market snapshot.
    #[serde(default)]
    pub snapshot: Map<String, Value>,
    /// Strategies: the original simulated account settings, used when
    /// `strategy_settings` is absent.
    #[serde(default)]
    pub simulation: Simulation,
    /// Strategies: the run's settings for the broker emulator (the
    /// instrument's tick size and minimum quantity, `strategy_properties`
    /// and the original settings), as the host resolved them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy_settings: Option<RunSettings>,
}

impl GuestInput {
    /// Returns the strategy settings of the job: `strategy_settings`, or
    /// the original `simulation` with a 0.01 tick and fractional quantities.
    pub fn settings(&self) -> RunSettings {
        self.strategy_settings.clone().unwrap_or(RunSettings {
            strategy_properties: None,
            initial_equity: Some(self.simulation.initial_equity),
            commission_bps: Some(self.simulation.commission_bps),
            slippage_bps: Some(self.simulation.slippage_bps),
            mintick: 0.01,
            min_qty: 0.0,
            currency_rates: None,
            timezone: None,
        })
    }
}

/// The reply a guest leaves in its memory for the host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GuestOutput {
    /// ABI version the guest speaks.
    pub abi: u32,
    /// Whether the run finished; `result` is set exactly when true.
    pub ok: bool,
    /// Outputs of a finished run.
    #[serde(default)]
    pub result: Option<RunResult>,
    /// Why the run stopped, when it did not finish.
    #[serde(default)]
    pub error: Option<GuestError>,
}

/// A guest-reported failure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GuestError {
    /// Failure category.
    pub kind: ErrorKind,
    /// Message for the script author.
    pub message: String,
}

/// What a module says about itself before any run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    /// ABI version of the guest glue.
    pub abi: u32,
    /// Version of `joseph-script-sdk` the guest was built with.
    pub sdk_version: String,
    /// The single role the module implements.
    pub role: Role,
    /// Catalog metadata and inputs.
    pub declaration: Declaration,
}

/// Draw style of a plot series.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotStyle {
    /// A connected line.
    #[default]
    Line,
    /// A stepped line.
    Step,
    /// A filled area.
    Area,
    /// A histogram from zero.
    Histogram,
    /// Columns from zero.
    Columns,
    /// Circles at each value.
    Circles,
    /// Crosses at each value.
    Crosses,
}

/// Where a plot series is shown.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotDisplay {
    /// Drawn on the chart and listed in the data window.
    #[default]
    All,
    /// Listed in the legend and data window only.
    DataWindow,
}

/// Presentation of one plot series, as in Python's `plot_styles`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlotStyling {
    /// CSS hex color.
    pub color: String,
    /// Draw style.
    pub style: PlotStyle,
    /// Pixel width, one through five.
    pub width: u8,
    /// Display offset in bars.
    pub offset: i32,
    /// Display mode; omitted when [`PlotDisplay::All`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<PlotDisplay>,
}

/// One value of a plot series.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlotPoint {
    /// Start of the bar the value belongs to.
    pub time_ms: i64,
    /// Value, or `None` for a gap such as warm-up.
    pub value: Option<f64>,
    /// Color of this point.
    pub color: String,
}

/// A named plot series.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlotSeries {
    /// Display and series name.
    pub name: String,
    /// One point per bar the script plotted on.
    pub points: Vec<PlotPoint>,
}

/// One bounded declarative visual object, as in Python's `visuals` and
/// `bar_visuals`: a stable script-local id, the drawing category and the
/// JSON coordinates, text and presentation of the object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Visual {
    /// Stable visual id unique within this script instance.
    pub id: String,
    /// Drawing category interpreted by the chart renderer: line, polyline,
    /// box, label, table, fill, hline, linefill, barcolor, bgcolor, shape,
    /// candle or bar.
    pub kind: String,
    /// JSON coordinates, text and presentation of the object.
    pub data: Value,
}

/// Notification priority of an alert event.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Severity {
    /// Informational.
    #[default]
    Info,
    /// Needs attention.
    Warning,
    /// An entry condition.
    Entry,
    /// Urgent.
    Critical,
}

/// A condition recorded on a confirmed bar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlertEvent {
    /// Stable condition name.
    pub name: String,
    /// Plain-text message.
    pub message: String,
    /// Start of the bar the condition matched on.
    pub time_ms: i64,
    /// Notification priority.
    pub severity: Severity,
}

/// What a queued strategy order asks for.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderAction {
    /// Hold a long position of the order quantity.
    Long,
    /// Hold a short position of the order quantity.
    Short,
    /// Close the position.
    Close,
}

/// Simulated outcome of a queued order.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    /// Waiting for the next bar's open.
    Pending,
    /// Filled at the next bar's open.
    Filled,
    /// Refused for insufficient simulated equity.
    Rejected,
    /// The position already matched the order.
    Unchanged,
    /// Withdrawn by the script on the bar it was queued.
    Cancelled,
}

/// A strategy order intent and its simulated outcome.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Order {
    /// Start of the bar the order was queued on.
    pub time_ms: i64,
    /// Requested position change.
    pub action: OrderAction,
    /// Close of the queuing bar, the planned entry price.
    pub reference: f64,
    /// Target absolute quantity; zero for a close.
    pub quantity: f64,
    /// Protective stop, if any.
    pub stop: Option<f64>,
    /// Profit target, if any.
    pub target: Option<f64>,
    /// Plain-text reason.
    pub comment: String,
    /// Simulated outcome.
    pub status: OrderStatus,
    /// Start of the bar the order filled on, if it filled.
    pub fill_time_ms: Option<i64>,
}

/// Direction of a simulated fill.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillSide {
    /// Bought base asset.
    Buy,
    /// Sold base asset.
    Sell,
}

/// Effect of a simulated fill on the position.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillEffect {
    /// Opened or increased a position.
    Entry,
    /// Closed or reduced a position.
    Exit,
    /// Flipped the position's direction.
    Reversal,
}

/// A simulated next-bar-open fill; never forwarded to execution.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    /// Start of the bar whose open filled the order.
    pub time_ms: i64,
    /// Direction.
    pub side: FillSide,
    /// Filled base quantity.
    pub quantity: f64,
    /// Fill price after slippage.
    pub price: f64,
    /// Commission paid.
    pub fee: f64,
    /// Effect on the position.
    pub effect: FillEffect,
}

/// Marked simulated equity at a bar's close.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EquityPoint {
    /// Start of the bar.
    pub time_ms: i64,
    /// Cash plus the position marked at the close.
    pub value: f64,
}

/// Simulation statistics, as in the Python runner.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Metrics {
    /// Starting cash.
    pub initial_equity: f64,
    /// Marked equity after the last bar.
    pub final_equity: f64,
    /// Final minus initial equity.
    pub net_profit: f64,
    /// Net profit as a percentage of the initial equity.
    pub return_pct: f64,
    /// Largest peak-to-trough fall of marked equity, in percent.
    pub max_drawdown_pct: f64,
    /// Number of fills.
    pub fill_count: u64,
    /// Total commission.
    pub fees: f64,
    /// Intents still waiting after the last bar.
    pub unfilled_intents: u64,
    /// Orders refused for insufficient equity.
    pub rejected_orders: u64,
}

/// Everything a finished run produced.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunResult {
    /// Plot series in first-plotted order.
    #[serde(default)]
    pub plots: Vec<PlotSeries>,
    /// Presentation of each plot series, by name.
    #[serde(default)]
    pub plot_styles: BTreeMap<String, PlotStyling>,
    /// Alert events, oldest first.
    #[serde(default)]
    pub alerts: Vec<AlertEvent>,
    /// Bounded declarative drawings, fills, coloring and tables, in
    /// creation order.
    #[serde(default)]
    pub visuals: Vec<Visual>,
    /// Per-bar colors, symbols and custom OHLC plots, separately bounded
    /// from the persistent drawing objects, in creation order.
    #[serde(default)]
    pub bar_visuals: Vec<Visual>,
    /// Strategy orders in bar order; empty for other roles.
    #[serde(default)]
    pub orders: Vec<Order>,
    /// Simulated fills; empty unless a strategy traded.
    #[serde(default)]
    pub fills: Vec<Fill>,
    /// Signed simulated position after the last bar.
    #[serde(default)]
    pub position_size: f64,
    /// Marked equity per bar; empty for roles other than strategy.
    #[serde(default)]
    pub equity_curve: Vec<EquityPoint>,
    /// Simulation statistics.
    #[serde(default)]
    pub metrics: Metrics,
    /// Filters: whether the instrument matched; `false` when unavailable.
    #[serde(default)]
    pub matched: Option<bool>,
    /// Filters: why the data was insufficient to decide, if it was.
    #[serde(default)]
    pub unavailable: Option<String>,
    /// Strategies: the record of the run on the broker emulator (declared
    /// properties, command tape, fills seen, protective levels), which the
    /// host verifies and turns into the orders, fills, equity, metrics and
    /// Strategy Report it returns. The fields above stay empty for
    /// strategies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backtest: Option<Backtest>,
}

impl RunResult {
    /// Returns a filter's three-way decision, or `None` for other roles.
    pub fn decision(&self) -> Option<crate::Decision> {
        match (&self.unavailable, self.matched) {
            (Some(reason), _) => Some(crate::Decision::Unavailable(reason.clone())),
            (None, Some(true)) => Some(crate::Decision::Match),
            (None, Some(false)) => Some(crate::Decision::NoMatch),
            (None, None) => None,
        }
    }

    /// Returns the plot series named `name`, if the script plotted it.
    pub fn plot(&self, name: &str) -> Option<&PlotSeries> {
        self.plots.iter().find(|plot| plot.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that bars default to final and omit absent optional fields.
    #[test]
    fn bars_default_to_final_and_skip_missing_fields() {
        let bar: Bar = serde_json::from_str(
            r#"{"time_ms":1,"open":1.5,"high":2,"low":1,"close":1.75,"volume":10}"#,
        )
        .expect("parses");
        assert!(bar.is_final);
        assert_eq!(bar.price(PriceSource::Hl2), 1.5);
        let json = serde_json::to_string(&bar).expect("serializes");
        assert!(!json.contains("quote_turnover"));
    }

    /// Checks the wire spelling of enums shared with the Python runner.
    #[test]
    fn enums_use_python_spellings() {
        let event = AlertEvent {
            name: "x".into(),
            message: "y".into(),
            time_ms: 1,
            severity: Severity::Critical,
        };
        let json = serde_json::to_string(&event).expect("serializes");
        assert!(json.ends_with(r#""severity":"CRITICAL"}"#));
        assert_eq!(
            serde_json::to_string(&PlotDisplay::DataWindow).expect("serializes"),
            "\"data_window\""
        );
    }

    /// Checks that a filter result reads back as its three-way decision.
    #[test]
    fn filter_results_expose_their_decision() {
        let mut result = RunResult {
            matched: Some(false),
            unavailable: Some("no data".into()),
            ..RunResult::default()
        };
        assert_eq!(
            result.decision(),
            Some(crate::Decision::Unavailable("no data".into()))
        );
        result.unavailable = None;
        assert_eq!(result.decision(), Some(crate::Decision::NoMatch));
        result.matched = None;
        assert_eq!(result.decision(), None);
    }
}
