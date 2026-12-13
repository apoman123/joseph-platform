// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Request and result models of the scripts API, ports of the Python
//! service's pydantic models (`scripts/models.py`) with their strict types,
//! unknown-field rejection and bounds.

use crate::api::error::V1Error;
use joseph_contracts::Timeframe;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Venues the Python `InstrumentIdStr` pattern accepts.
const VENUES: [&str; 17] = [
    "bybit",
    "okx",
    "coinbase",
    "kraken",
    "deriv",
    "binance",
    "hyperliquid",
    "lighter",
    "bitget",
    "mexc",
    "twse",
    "tpex",
    "nasdaq",
    "nyse",
    "cboe",
    "treasury",
    "mock",
];
/// Market types the Python `InstrumentIdStr` pattern accepts.
const MARKET_TYPES: [&str; 6] = ["perp", "spot", "future", "stock", "etf", "rate"];

/// Parses the JSON request `body` into `T`, failing like FastAPI's request
/// validation with a 422 `VALIDATION_FAILED` and the field error.
pub fn parse_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, V1Error> {
    serde_json::from_slice(body).map_err(|err| {
        V1Error::validation("The request is invalid.").with_field("body", err.to_string())
    })
}

/// Returns whether `id` matches the Python `InstrumentIdStr` pattern.
pub fn valid_instrument_id(id: &str) -> bool {
    let mut parts = id.splitn(3, ':');
    let (Some(venue), Some(market), Some(symbol)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    VENUES.contains(&venue)
        && MARKET_TYPES.contains(&market)
        && (1..=64).contains(&symbol.len())
        && symbol
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._/-".contains(&byte))
}

/// Returns whether `id` matches the Python `ScriptRef` pattern: a tenant
/// slug, `builtin:<id>` or `plugin:<entry>:<id>`.
pub fn valid_script_ref(id: &str) -> bool {
    /// Checks `[a-z][a-z0-9{extra}]{0,max}`.
    fn slug(text: &str, extra: &[u8], max: usize) -> bool {
        let mut bytes = text.bytes();
        bytes.next().is_some_and(|first| first.is_ascii_lowercase())
            && text.len() <= max + 1
            && bytes.all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || extra.contains(&byte)
            })
    }
    if let Some(rest) = id.strip_prefix("builtin:") {
        return slug(rest, b"_-", 63);
    }
    if let Some(rest) = id.strip_prefix("plugin:") {
        let Some((entry, name)) = rest.split_once(':') else {
            return false;
        };
        return (1..=64).contains(&entry.len())
            && entry.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_.-".contains(&byte)
            })
            && slug(name, b"_-", 63);
    }
    slug(id, b"-", 62)
}

/// Rewrites the numbers in `value` the way pydantic stores decoded JSON:
/// integers keep their digits, other numbers become the shortest float text
/// (`2.50` → `2.5`, `1e3` → `1000.0`). Stored bodies then match what the
/// Python service would write, so its compare-and-swap updates succeed on
/// rows the Rust service wrote.
pub fn normalize_numbers(value: &mut Value) {
    match value {
        Value::Number(number) if !(number.is_i64() || number.is_u64()) => {
            if let Some(float) = number.as_f64().and_then(serde_json::Number::from_f64) {
                *number = float;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_numbers),
        Value::Object(map) => map.values_mut().for_each(normalize_numbers),
        _ => {}
    }
}

/// Checks the Python `JsonInputs` bound: finite JSON of at most 64 KiB.
pub fn check_inputs_size(inputs: &Map<String, Value>) -> Result<(), V1Error> {
    let size = serde_json::to_vec(inputs).map_or(usize::MAX, |text| text.len());
    if size > 65_536 {
        return Err(V1Error::validation("The request is invalid.")
            .with_field("body.inputs", "Value error, inputs exceed sixty-four KiB"));
    }
    Ok(())
}

/// Parses a timeframe token the Rust service serves.
pub fn parse_tf(raw: &str, field: &str) -> Result<Timeframe, V1Error> {
    serde_json::from_value(Value::String(raw.to_owned())).map_err(|_| {
        V1Error::validation("The request is invalid.")
            .with_field(field, format!("unsupported timeframe {raw:?}"))
    })
}

/// Default bar count of a run.
fn default_limit() -> u64 {
    500
}

/// Default initial simulated equity.
fn default_equity() -> f64 {
    10_000.0
}

/// One run of a script (Python `ScriptRun`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptRun {
    /// Pinned tenant version; ignored for catalog scripts.
    #[serde(default)]
    pub version: Option<u64>,
    /// Canonical instrument id.
    pub instrument_id: String,
    /// Chart timeframe token.
    pub tf: String,
    /// Most bars, 2 to 5,000.
    #[serde(default = "default_limit")]
    pub limit: u64,
    /// Inclusive start.
    #[serde(default)]
    pub from_ms: Option<u64>,
    /// Exclusive visibility end.
    #[serde(default)]
    pub to_ms: Option<u64>,
    /// Start of the displayed window for intrabar requests.
    #[serde(default)]
    pub window_from_ms: Option<u64>,
    /// Evaluate the provisional bar (indicators only).
    #[serde(default)]
    pub include_open: bool,
    /// Input overrides.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Initial simulated cash.
    #[serde(default = "default_equity")]
    pub initial_equity: f64,
    /// Commission per fill in basis points.
    #[serde(default)]
    pub commission_bps: f64,
    /// Slippage per fill in basis points.
    #[serde(default)]
    pub slippage_bps: f64,
    /// A Pine strategy's `strategy()` properties to override (Python
    /// `strategy_properties`); left out when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy_properties: Option<Map<String, Value>>,
    /// The account currency's rate feed (Python `currency_rates`):
    /// `(time each takes effect, rate)` pairs, the previous daily closes
    /// of the pair; left out when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency_rates: Option<Vec<(i64, f64)>>,
    /// The benchmark symbol a strategy compares against (Python
    /// `benchmark_instrument`): the host fetches its closes aligned with
    /// the run's bars, and the report computes the alpha, beta and
    /// information ratio; left out when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benchmark_instrument: Option<String>,
    /// Keep the run in the history (`/v1/backtests`); strategies only
    /// (Python `persist`).
    #[serde(default)]
    pub persist: bool,
}

impl ScriptRun {
    /// Applies the Python model's bounds; returns the parsed timeframe.
    pub fn check(&self) -> Result<Timeframe, V1Error> {
        let mut fields = Vec::new();
        if self.version == Some(0) {
            fields.push(("body.version", "Input should be greater than or equal to 1"));
        }
        if !valid_instrument_id(&self.instrument_id) {
            fields.push(("body.instrument_id", "String should match pattern"));
        }
        if !(2..=5_000).contains(&self.limit) {
            fields.push(("body.limit", "Input should be between 2 and 5000"));
        }
        if !(self.initial_equity.is_finite()
            && self.initial_equity > 0.0
            && self.initial_equity <= 1e12)
        {
            fields.push(("body.initial_equity", "Input should be in (0, 1e12]"));
        }
        for (field, value) in [
            ("body.commission_bps", self.commission_bps),
            ("body.slippage_bps", self.slippage_bps),
        ] {
            if !(value.is_finite() && (0.0..=1_000.0).contains(&value)) {
                fields.push((field, "Input should be between 0 and 1000"));
            }
        }
        if let Some((field, message)) = fields.first() {
            return Err(V1Error::validation("The request is invalid.").with_field(*field, *message));
        }
        if let Some(benchmark) = &self.benchmark_instrument
            && !valid_instrument_id(benchmark)
        {
            return Err(V1Error::validation("The request is invalid.")
                .with_field("body.benchmark_instrument", "String should match pattern"));
        }
        check_inputs_size(&self.inputs)?;
        if let Some(properties) = &self.strategy_properties {
            check_inputs_size(properties)?;
        }
        if let Some(rates) = &self.currency_rates
            && (rates.is_empty()
                || rates
                    .iter()
                    .any(|(time_ms, rate)| *time_ms < 0 || !(rate.is_finite() && *rate > 0.0)))
        {
            return Err(V1Error::validation("The request is invalid.")
                .with_field("body.currency_rates", "List should have at least 1 item"));
        }
        parse_tf(&self.tf, "body.tf")
    }

    /// True when the run carries backtest settings: non-default equity,
    /// commission, slippage, strategy properties, a currency rate feed,
    /// or a benchmark instrument. Only strategies may set these; other
    /// kinds are refused at the run entry.
    pub fn requests_backtest_settings(&self) -> bool {
        self.initial_equity != default_equity()
            || self.commission_bps != 0.0
            || self.slippage_bps != 0.0
            || self.strategy_properties.is_some()
            || self.currency_rates.is_some()
            || self.benchmark_instrument.is_some()
    }
}

/// One study of a batched run (Python `ScriptBatchItem`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptBatchItem {
    /// Script reference.
    pub script_id: String,
    /// Pinned tenant version.
    #[serde(default)]
    pub version: Option<u64>,
    /// Input overrides of this study.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Etag of the result the client holds.
    #[serde(default)]
    pub base_etag: Option<String>,
}

/// A batched run (Python `ScriptBatchRun`): shared run fields plus studies.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptBatchRun {
    /// Pinned tenant version (shared).
    #[serde(default)]
    pub version: Option<u64>,
    /// Canonical instrument id.
    pub instrument_id: String,
    /// Chart timeframe token.
    pub tf: String,
    /// Most bars.
    #[serde(default = "default_limit")]
    pub limit: u64,
    /// Inclusive start.
    #[serde(default)]
    pub from_ms: Option<u64>,
    /// Exclusive visibility end.
    #[serde(default)]
    pub to_ms: Option<u64>,
    /// Start of the displayed window.
    #[serde(default)]
    pub window_from_ms: Option<u64>,
    /// Evaluate the provisional bar.
    #[serde(default)]
    pub include_open: bool,
    /// Shared input overrides, under each study's own.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Initial simulated cash.
    #[serde(default = "default_equity")]
    pub initial_equity: f64,
    /// Commission per fill in basis points.
    #[serde(default)]
    pub commission_bps: f64,
    /// Slippage per fill in basis points.
    #[serde(default)]
    pub slippage_bps: f64,
    /// A Pine strategy's `strategy()` properties to override (Python
    /// `strategy_properties`); left out when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy_properties: Option<Map<String, Value>>,
    /// The account currency's rate feed (Python `currency_rates`), shared
    /// by the studies; left out when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency_rates: Option<Vec<(i64, f64)>>,
    /// The benchmark symbol (Python `benchmark_instrument`), shared by
    /// the studies; left out when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benchmark_instrument: Option<String>,
    /// Keep every strategy study in the history (`/v1/backtests`);
    /// strategies only (Python `persist`, inherited from `ScriptRun`).
    #[serde(default)]
    pub persist: bool,
    /// One to sixteen studies.
    pub runs: Vec<ScriptBatchItem>,
}

impl ScriptBatchRun {
    /// Returns the shared run of study `item`: its version and the shared
    /// inputs overridden by its own.
    pub fn single(&self, item: &ScriptBatchItem) -> ScriptRun {
        let mut inputs = self.inputs.clone();
        inputs.extend(item.inputs.clone());
        ScriptRun {
            version: item.version,
            instrument_id: self.instrument_id.clone(),
            tf: self.tf.clone(),
            limit: self.limit,
            from_ms: self.from_ms,
            to_ms: self.to_ms,
            window_from_ms: self.window_from_ms,
            include_open: self.include_open,
            inputs,
            initial_equity: self.initial_equity,
            commission_bps: self.commission_bps,
            slippage_bps: self.slippage_bps,
            strategy_properties: self.strategy_properties.clone(),
            currency_rates: self.currency_rates.clone(),
            benchmark_instrument: self.benchmark_instrument.clone(),
            persist: self.persist,
        }
    }

    /// Applies the Python model's bounds; returns the parsed timeframe.
    pub fn check(&self) -> Result<Timeframe, V1Error> {
        let invalid = |field: &str, message: &str| {
            Err(V1Error::validation("The request is invalid.").with_field(field, message))
        };
        if !(1..=16).contains(&self.runs.len()) {
            return invalid("body.runs", "List should have 1 to 16 items");
        }
        for (index, item) in self.runs.iter().enumerate() {
            if !valid_script_ref(&item.script_id) {
                return invalid(
                    &format!("body.runs.{index}.script_id"),
                    "String should match pattern",
                );
            }
            if item.version == Some(0) {
                return invalid(
                    &format!("body.runs.{index}.version"),
                    "Input should be greater than or equal to 1",
                );
            }
            if item.base_etag.as_ref().is_some_and(|tag| {
                tag.len() != 32
                    || !tag
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }) {
                return invalid(
                    &format!("body.runs.{index}.base_etag"),
                    "String should match pattern '^[0-9a-f]{32}$'",
                );
            }
            check_inputs_size(&item.inputs)?;
        }
        self.single(&ScriptBatchItem {
            script_id: String::new(),
            version: self.version,
            inputs: Map::new(),
            base_etag: None,
        })
        .check()
    }
}

/// A declared additional series of a script (Python `SeriesRequest`).
#[derive(Clone, Debug, Deserialize)]
pub struct SeriesRequest {
    /// Symbol; the chart's when None.
    #[serde(default)]
    pub instrument_id: Option<String>,
    /// Timeframe token or `auto`.
    pub tf: String,
    /// Most bars.
    #[serde(default = "default_limit")]
    pub limit: u64,
    /// Lower-timeframe bars inside the newest chart bars.
    #[serde(default)]
    pub intrabars: bool,
    /// Input whose value, unless `auto`, replaces `tf`.
    #[serde(default)]
    pub tf_input: String,
    /// Bar field whose presence makes intrabars unnecessary.
    #[serde(default)]
    pub unless: String,
    /// Boolean input switching `unless` on.
    #[serde(default)]
    pub unless_input: String,
}

/// One plot point (Python `PlotPoint`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PlotPoint {
    /// Bar start.
    pub time_ms: i64,
    /// Finite value, or None during warm-up.
    pub value: Option<f64>,
    /// Optional hex color.
    #[serde(default)]
    pub color: Option<String>,
    /// True where a Pine point's color is `na`; left out otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
}

/// One plot series (Python `PlotSeries`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PlotSeries {
    /// Series name, 1 to 64 characters.
    pub name: String,
    /// At most 5,000 points.
    pub points: Vec<PlotPoint>,
}

/// Default fill effect.
fn entry_effect() -> String {
    "entry".into()
}

/// One simulated fill (Python `SimulatedFill`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SimulatedFill {
    /// Fill bar start.
    pub time_ms: i64,
    /// `buy` or `sell`.
    pub side: String,
    /// Positive base quantity.
    pub quantity: f64,
    /// Fill price.
    pub price: f64,
    /// Commission.
    pub fee: f64,
    /// `entry`, `exit` or `reversal`.
    #[serde(default = "entry_effect")]
    pub effect: String,
}

/// One queued strategy order (Python `StrategyOrder`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StrategyOrder {
    /// Bar start the order was queued on.
    pub time_ms: i64,
    /// `long`, `short` or `close`.
    pub action: String,
    /// Target absolute base quantity.
    pub quantity: f64,
    /// Close of the queuing bar.
    pub reference: f64,
    /// Protective stop.
    #[serde(default)]
    pub stop: Option<f64>,
    /// Profit target.
    #[serde(default)]
    pub target: Option<f64>,
    /// Reason.
    #[serde(default)]
    pub comment: String,
    /// `pending`, `filled`, `rejected` or `unchanged`.
    pub status: String,
    /// Bar whose open filled the order.
    #[serde(default)]
    pub fill_time_ms: Option<i64>,
}

/// One round trip (Python `StrategyTrade`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StrategyTrade {
    /// `LONG` or `SHORT`.
    pub direction: String,
    /// Opening fill bar start.
    pub entry_time_ms: i64,
    /// Closing fill bar start.
    #[serde(default)]
    pub exit_time_ms: Option<i64>,
    /// Largest absolute quantity held.
    pub quantity: f64,
    /// Average opening price.
    pub entry_price: f64,
    /// Average closing price.
    #[serde(default)]
    pub exit_price: Option<f64>,
    /// Commissions.
    #[serde(default)]
    pub fees: f64,
    /// Realized profit.
    #[serde(default)]
    pub pnl: Option<f64>,
    /// Profit relative to the opening notional.
    #[serde(default)]
    pub return_pct: Option<f64>,
}

/// Default alert severity.
fn info() -> String {
    "INFO".into()
}

/// One previewed alert event (Python `ScriptAlertEvent`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptAlertEvent {
    /// Condition name.
    pub name: String,
    /// Message.
    pub message: String,
    /// Bar start.
    pub time_ms: i64,
    /// Severity.
    #[serde(default = "info")]
    pub severity: String,
    /// A Pine `alert()` call's own frequency; absent for other events,
    /// which follow the alert job's frequency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freq: Option<String>,
    /// `alert`, `alertcondition` or `order_fill` for Pine; left out for
    /// Python.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// One drawing (Python `ScriptVisual`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptVisual {
    /// Stable id.
    pub id: String,
    /// Drawing kind.
    pub kind: String,
    /// JSON data.
    pub data: Map<String, Value>,
}

/// Validated result of one script run (Python `ScriptResult`), in the
/// model's field order.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptResult {
    /// Script id.
    pub script_id: String,
    /// Version evaluated (0 for catalog scripts).
    pub version: i64,
    /// Role.
    pub kind: String,
    /// Code identity.
    pub source_hash: String,
    /// Instrument.
    pub instrument_id: String,
    /// Timeframe token.
    pub tf: String,
    /// Bars evaluated.
    pub bars_count: u64,
    /// Feed state of the source.
    pub feed_state: String,
    /// Source label.
    pub data_source: String,
    /// Whether the history had no gaps.
    pub complete: bool,
    /// Plots share the price pane.
    pub overlay: bool,
    /// Plot series.
    pub plots: Vec<PlotSeries>,
    /// Simulated fills.
    pub fills: Vec<SimulatedFill>,
    /// Queued strategy orders.
    #[serde(default)]
    pub orders: Vec<StrategyOrder>,
    /// Round trips.
    #[serde(default)]
    pub trades: Vec<StrategyTrade>,
    /// Signed simulated position after the last bar.
    #[serde(default)]
    pub position_size: f64,
    /// Marked equity.
    pub equity_curve: Vec<PlotPoint>,
    /// Finite statistics.
    pub metrics: BTreeMap<String, f64>,
    /// Filter decision.
    #[serde(default)]
    pub matched: Option<bool>,
    /// Alert events.
    #[serde(default)]
    pub alerts: Vec<ScriptAlertEvent>,
    /// Drawings.
    #[serde(default)]
    pub visuals: Vec<ScriptVisual>,
    /// Per-series style settings.
    #[serde(default)]
    pub plot_styles: BTreeMap<String, Map<String, Value>>,
    /// Closed bar starts (text) to closes.
    #[serde(default)]
    pub bar_closes: BTreeMap<String, i64>,
    /// Per-bar visuals.
    #[serde(default)]
    pub bar_visuals: Vec<ScriptVisual>,
    /// What a tenant script printed; None for catalog scripts.
    #[serde(default)]
    pub console: Option<ScriptConsole>,
    /// Pine-only output (Python `PineResult`); left out for Python scripts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pine: Option<Value>,
    /// The Strategy Report contract (`report`, `fills`, `pending`) of a
    /// strategy run, for Pine, Python and Rust strategies alike; left out
    /// for other roles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<Value>,
    /// The id the run was kept under in the history
    /// (`/v1/backtests`); left out unless the run asked to persist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

/// A JSON type a known key of an open object must have (Python
/// `VisualData` and `PlotStyleSpec`).
#[derive(Clone, Copy)]
enum Json {
    /// A string.
    Text,
    /// A string or null.
    TextOrNull,
    /// An integer.
    Int,
    /// An integer or null.
    IntOrNull,
    /// A number.
    Number,
    /// A number or null.
    NumberOrNull,
    /// A boolean.
    Bool,
    /// A string or a number.
    TextOrNumber,
    /// An array.
    Array,
    /// An object.
    Object,
}

impl Json {
    /// Returns whether `value` has this type.
    fn admits(self, value: &Value) -> bool {
        let integer = |value: &Value| value.is_i64() || value.is_u64();
        match self {
            Self::Text => value.is_string(),
            Self::TextOrNull => value.is_string() || value.is_null(),
            Self::Int => integer(value),
            Self::IntOrNull => integer(value) || value.is_null(),
            Self::Number => value.is_number(),
            Self::NumberOrNull => value.is_number() || value.is_null(),
            Self::Bool => value.is_boolean(),
            Self::TextOrNumber => value.is_string() || value.is_number(),
            Self::Array => value.is_array(),
            Self::Object => value.is_object(),
        }
    }
}

/// The typed keys of `VisualData`; other keys are kept as written.
const VISUAL_DATA_TYPES: &[(&str, Json)] = &[
    ("from_ms", Json::IntOrNull),
    ("from_price", Json::NumberOrNull),
    ("to_ms", Json::IntOrNull),
    ("to_price", Json::NumberOrNull),
    ("color", Json::TextOrNull),
    ("width", Json::Number),
    ("style", Json::Text),
    ("extend", Json::Text),
    ("points", Json::Array),
    ("closed", Json::Bool),
    ("fill", Json::TextOrNull),
    ("lower", Json::NumberOrNull),
    ("upper", Json::NumberOrNull),
    ("opacity", Json::Number),
    ("text", Json::Text),
    ("time_ms", Json::IntOrNull),
    ("price", Json::NumberOrNull),
    ("position", Json::Text),
    ("rows", Json::Array),
    ("background", Json::TextOrNull),
    ("name", Json::Text),
    ("first", Json::Text),
    ("second", Json::Text),
    ("open", Json::NumberOrNull),
    ("high", Json::NumberOrNull),
    ("low", Json::NumberOrNull),
    ("close", Json::NumberOrNull),
    ("shape", Json::Text),
    ("textcolor", Json::TextOrNull),
    ("size", Json::TextOrNumber),
    ("textalign", Json::Text),
    ("tooltip", Json::Text),
    ("text_font_family", Json::Text),
    ("text_formatting", Json::Text),
    ("yloc", Json::Text),
    ("xloc", Json::Text),
    ("bar_index", Json::Int),
    ("force_overlay", Json::Bool),
    ("border_color", Json::TextOrNull),
    ("border_width", Json::Number),
    ("border_style", Json::Text),
    ("text_size", Json::Text),
    ("text_color", Json::TextOrNull),
    ("text_halign", Json::Text),
    ("text_valign", Json::Text),
    ("text_wrap", Json::Text),
    ("columns", Json::Int),
    ("row_count", Json::Int),
    ("cells", Json::Array),
    ("merges", Json::Array),
    ("frame_color", Json::TextOrNull),
    ("frame_width", Json::Number),
    ("curved", Json::Bool),
    ("line_style", Json::Text),
    ("line_width", Json::Number),
    ("first_line", Json::Object),
    ("second_line", Json::Object),
    ("hidden", Json::Bool),
    ("editable", Json::Bool),
    ("title", Json::Text),
    ("fill_gaps", Json::Bool),
    ("show_last", Json::Int),
    ("colors", Json::Array),
    ("gradient", Json::Object),
    ("pine_shape", Json::Text),
    ("location", Json::Text),
    ("value", Json::NumberOrNull),
    ("plot", Json::Text),
    ("offset", Json::Int),
    ("char", Json::Text),
    ("arrow_min_height", Json::Number),
    ("arrow_max_height", Json::Number),
    ("wickcolor", Json::TextOrNull),
    ("bordercolor", Json::TextOrNull),
];

/// The typed keys of `PlotStyleSpec`; other keys are kept as written.
const PLOT_STYLE_TYPES: &[(&str, Json)] = &[
    ("color", Json::TextOrNull),
    ("style", Json::Text),
    ("width", Json::Number),
    ("offset", Json::Int),
    ("display", Json::Text),
    ("hidden", Json::Bool),
    ("line_style", Json::Text),
    ("title", Json::Text),
    ("pine_style", Json::Text),
    ("display_flags", Json::Array),
    ("palette", Json::Array),
    ("editable", Json::Bool),
    ("format", Json::Text),
    ("precision", Json::Int),
    ("trackprice", Json::Bool),
    ("histbase", Json::NumberOrNull),
    ("join", Json::Bool),
    ("show_last", Json::Int),
    ("force_overlay", Json::Bool),
    ("shape", Json::Object),
    ("arrow", Json::Object),
    ("role", Json::Text),
    ("series_of", Json::Text),
];

/// Returns whether every known key of `object` has its type.
fn typed(object: &Map<String, Value>, types: &[(&str, Json)]) -> bool {
    types
        .iter()
        .all(|(key, json)| object.get(*key).is_none_or(|value| json.admits(value)))
}

/// Visual kinds the Python model accepts.
const VISUAL_KINDS: [&str; 13] = [
    "line", "polyline", "box", "label", "table", "fill", "hline", "linefill", "barcolor",
    "bgcolor", "shape", "candle", "bar",
];

impl ScriptResult {
    /// Applies the Python model's value constraints that serde does not.
    pub fn check(&self) -> bool {
        let finite = |value: f64| value.is_finite();
        let color_ok = |color: &Option<String>| {
            color.as_ref().is_none_or(|text| {
                text.strip_prefix('#').is_some_and(|hex| {
                    matches!(hex.len(), 3 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
                })
            })
        };
        let point_ok = |point: &PlotPoint| point.value.is_none_or(finite) && color_ok(&point.color);
        let chars = |text: &str| text.chars().count();
        matches!(
            self.kind.as_str(),
            "indicator" | "strategy" | "filter" | "alert"
        ) && finite(self.position_size)
            && self.plots.len() <= 64
            && self.plots.iter().all(|plot| {
                (1..=64).contains(&chars(&plot.name))
                    && plot.points.len() <= 5_000
                    && plot.points.iter().all(point_ok)
            })
            && self.fills.len() <= 4_000
            && self.fills.iter().all(|fill| {
                matches!(fill.side.as_str(), "buy" | "sell")
                    && matches!(fill.effect.as_str(), "entry" | "exit" | "reversal")
                    && fill.quantity.is_finite()
                    && fill.quantity > 0.0
                    && fill.price.is_finite()
                    && fill.price > 0.0
                    && fill.fee.is_finite()
                    && fill.fee >= 0.0
            })
            && self.orders.len() <= 4_000
            && self.orders.iter().all(|order| {
                matches!(order.action.as_str(), "long" | "short" | "close")
                    && matches!(
                        order.status.as_str(),
                        "pending" | "filled" | "rejected" | "unchanged"
                    )
                    && order.quantity.is_finite()
                    && order.quantity >= 0.0
                    && order.reference.is_finite()
                    && order.reference > 0.0
                    && order.stop.is_none_or(|stop| stop.is_finite() && stop > 0.0)
                    && order
                        .target
                        .is_none_or(|target| target.is_finite() && target > 0.0)
                    && chars(&order.comment) <= 120
            })
            && self.equity_curve.len() <= 5_000
            && self.equity_curve.iter().all(point_ok)
            && self.metrics.values().all(|value| finite(*value))
            && self.alerts.len() <= 2_000
            && self.alerts.iter().all(|alert| {
                (1..=64).contains(&chars(&alert.name))
                    && (1..=500).contains(&chars(&alert.message))
                    && matches!(
                        alert.severity.as_str(),
                        "INFO" | "WARNING" | "ENTRY" | "CRITICAL"
                    )
                    && alert.freq.as_deref().is_none_or(|frequency| {
                        matches!(frequency, "once_per_bar" | "once_per_bar_close" | "all")
                    })
                    && alert.source.as_deref().is_none_or(|source| {
                        matches!(source, "alert" | "alertcondition" | "order_fill")
                    })
            })
            && self.visuals.len() <= 500
            && self.bar_visuals.len() <= 16_000
            && self.visuals.iter().chain(&self.bar_visuals).all(|visual| {
                (1..=100).contains(&chars(&visual.id))
                    && VISUAL_KINDS.contains(&visual.kind.as_str())
                    && typed(&visual.data, VISUAL_DATA_TYPES)
            })
            && self
                .plot_styles
                .values()
                .all(|style| typed(style, PLOT_STYLE_TYPES))
            && self.console.as_ref().is_none_or(ScriptConsole::check)
    }
}

/// Most diagnostics one script error carries (Python `MAX_DIAGNOSTICS`).
pub const MAX_DIAGNOSTICS: usize = 20;

/// One problem at a 1-based line and column of a user script (Python
/// `ScriptDiagnostic`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptDiagnostic {
    /// `error`, `warning` or `info`.
    pub severity: String,
    /// Plain-language explanation, at most 1000 characters.
    pub message: String,
    /// 1-based line.
    pub line: u64,
    /// 1-based column in characters.
    pub column: u64,
    /// Last line of the marked range, or None for a point.
    #[serde(default)]
    pub end_line: Option<u64>,
    /// Column just past the marked range, or None.
    #[serde(default)]
    pub end_column: Option<u64>,
    /// Short kind such as `SyntaxError`, or None.
    #[serde(default)]
    pub code: Option<String>,
}

impl ScriptDiagnostic {
    /// Applies the Python model's value constraints that serde does not.
    pub fn check(&self) -> bool {
        matches!(self.severity.as_str(), "error" | "warning" | "info")
            && self.message.chars().count() <= 1000
            && self.line >= 1
            && self.column >= 1
            && self.end_line.is_none_or(|line| line >= 1)
            && self.end_column.is_none_or(|column| column >= 1)
            && self
                .code
                .as_ref()
                .is_none_or(|code| code.chars().count() <= 64)
    }
}

/// Bounded output a script printed during one run (Python
/// `ScriptConsole`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScriptConsole {
    /// Printed lines without line breaks.
    pub lines: Vec<String>,
    /// Whether later output was dropped at a limit.
    pub truncated: bool,
}

impl ScriptConsole {
    /// Applies the Python model's bounds: at most two hundred lines of at
    /// most two thousand characters.
    pub fn check(&self) -> bool {
        self.lines.len() <= 200 && self.lines.iter().all(|line| line.chars().count() <= 2000)
    }
}

/// Keeps the valid diagnostics of an untrusted runner reply (Python
/// `diagnostics_of`): the first twenty valid `ScriptDiagnostic` objects
/// with every field present, or none when `raw` is not a list.
pub fn diagnostics_of(raw: &Value) -> Vec<Value> {
    raw.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| serde_json::from_value::<ScriptDiagnostic>(item.clone()).ok())
        .filter(ScriptDiagnostic::check)
        .take(MAX_DIAGNOSTICS)
        .filter_map(|diagnostic| serde_json::to_value(diagnostic).ok())
        .collect()
}

/// Reads the console of an untrusted runner reply (Python `console_of`):
/// the `ScriptConsole` object, or null when `raw` is not a valid one.
pub fn console_of(raw: &Value) -> Value {
    serde_json::from_value::<ScriptConsole>(raw.clone())
        .ok()
        .filter(ScriptConsole::check)
        .and_then(|console| serde_json::to_value(console).ok())
        .unwrap_or(Value::Null)
}

/// Outcome of one study of a batched run (Python `ScriptBatchEntry`).
#[derive(Clone, Debug, Serialize)]
pub struct ScriptBatchEntry {
    /// Requested script id.
    pub script_id: String,
    /// Result, or None on failure or patch.
    pub result: Option<ScriptResult>,
    /// Failure text.
    pub error: Option<String>,
    /// Where a tenant script's validation or run failed; None otherwise.
    pub diagnostics: Option<Vec<Value>>,
    /// Content tag of the result.
    pub etag: Option<String>,
    /// Patch against the client's copy; `{}` when unchanged.
    pub patch: Option<Map<String, Value>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Accepts the Python patterns' ids and rejects others.
    #[test]
    fn validates_ids_like_python() {
        assert!(valid_instrument_id("mock:perp:BTCUSD"));
        assert!(valid_instrument_id("treasury:rate:UST10Y"));
        assert!(!valid_instrument_id("BTCUSDT"));
        assert!(!valid_instrument_id("ftx:perp:BTC"));
        assert!(valid_script_ref("builtin:ema-trend-long"));
        assert!(valid_script_ref("builtin:anchored_vwap"));
        assert!(valid_script_ref("plugin:system-probe:probe-long"));
        assert!(valid_script_ref("my-script"));
        assert!(!valid_script_ref("Builtin:ema"));
        assert!(!valid_script_ref("plugin:x"));
    }

    /// Stores numbers as pydantic writes them back.
    #[test]
    fn normalizes_numbers_like_pydantic() {
        let mut value: Value =
            serde_json::from_str(r#"{"a":2.50,"b":[1e3,7],"c":"2.50"}"#).unwrap();
        normalize_numbers(&mut value);
        assert_eq!(value.to_string(), r#"{"a":2.5,"b":[1000.0,7],"c":"2.50"}"#);
    }

    /// Rejects unknown fields and wrong types like `extra=forbid, strict`.
    #[test]
    fn runs_are_strict() {
        let run: ScriptRun =
            parse_body(br#"{"instrument_id":"mock:perp:BTCUSD","tf":"5m"}"#).unwrap();
        assert_eq!((run.limit, run.initial_equity), (500, 10_000.0));
        assert!(run.check().is_ok());
        assert!(
            parse_body::<ScriptRun>(br#"{"instrument_id":"mock:perp:BTCUSD","tf":"5m","x":1}"#)
                .is_err()
        );
        assert!(
            parse_body::<ScriptRun>(
                br#"{"instrument_id":"mock:perp:BTCUSD","tf":"5m","limit":"5"}"#
            )
            .is_err()
        );
    }
}
