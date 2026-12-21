// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Screener request and response models and their rules, a port of the
//! Python Market service's `joseph/screening/models.py`.
//!
//! Request models check only JSON types (and refuse unknown fields);
//! [`check_screen`] and [`check_setup`] apply the limits with the Python
//! messages in the Python order, so both services refuse the same input
//! alike. Serialized models keep the Python field order.

use crate::{api::error::V1Error, scripts::models::valid_script_ref};
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::screener::FIXED_COLUMNS;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Most indicator or script value columns of one screen.
pub const MAX_COLUMNS: usize = 15;
/// Most filters of one screen.
pub const MAX_FILTERS: usize = 20;
/// Most bars a crossed filter looks back.
pub const MAX_WITHIN: i64 = 20;
/// Most instruments one screen evaluates.
pub const MAX_SYMBOLS: i64 = 10_000;
/// Fewest bars a value column reads.
pub const MIN_HISTORY: i64 = 50;
/// Most bars a value column reads.
pub const MAX_HISTORY: i64 = 1000;
/// Longest setup name, column title, plot or alertcondition name.
pub const MAX_NAME: usize = 64;
/// Most saved setups of one user.
pub const MAX_SETUPS: i64 = 50;
/// Most hidden columns a setup view lists.
pub const MAX_HIDDEN: usize = 25;

/// What a universe names (Python `ScreenUniverse.kind`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UniverseKind {
    /// One of the caller's watchlists, in its order.
    Watchlist,
    /// A venue's preset list.
    Preset,
    /// Every instrument of a venue.
    Venue,
}

/// The instruments a screen evaluates (Python `ScreenUniverse`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenUniverse {
    /// What the universe names.
    pub kind: UniverseKind,
    /// The list of a watchlist universe.
    #[serde(default)]
    pub watchlist_id: Option<String>,
    /// The preset of a preset universe.
    #[serde(default)]
    pub preset_id: Option<String>,
    /// The venue of a venue universe.
    #[serde(default)]
    pub venue: Option<Venue>,
    /// Optional market type of a venue universe.
    #[serde(default)]
    pub market_type: Option<MarketType>,
    /// Optional symbol or name search of a venue universe.
    #[serde(default)]
    pub query: String,
}

/// Returns the default timeframe of a value column.
fn daily() -> String {
    "1d".into()
}

/// An indicator or script value column (Python `ScreenColumn`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenColumn {
    /// Id filters and sorting use.
    pub column_id: String,
    /// Built-in, plugin or own script.
    pub script_id: String,
    /// Own script version, latest when None.
    #[serde(default)]
    pub version: Option<i64>,
    /// Input overrides of this column.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Timeframe of the bars the script runs on.
    #[serde(default = "daily")]
    pub tf: String,
    /// The plot to read; the first plot when None and no alertcondition
    /// is named.
    #[serde(default)]
    pub plot: Option<String>,
    /// An alert condition to read as 1 where it fired and 0 elsewhere.
    #[serde(default)]
    pub alertcondition: Option<String>,
    /// Column title; the script's name when empty.
    #[serde(default)]
    pub title: String,
}

/// How a filter compares its column (Python `FilterOp`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    /// Latest value above.
    Above,
    /// Latest value below.
    Below,
    /// Latest value at least.
    AtLeast,
    /// Latest value at most.
    AtMost,
    /// Latest value equal.
    Equal,
    /// Latest value not equal.
    NotEqual,
    /// Latest value within `value`..=`value2`.
    Between,
    /// Latest value outside `value`..=`value2`.
    Outside,
    /// Crossed above on one of the last `within` bars.
    CrossedAbove,
    /// Crossed below on one of the last `within` bars.
    CrossedBelow,
}

impl FilterOp {
    /// Returns the operator's wire name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Above => "above",
            Self::Below => "below",
            Self::AtLeast => "at_least",
            Self::AtMost => "at_most",
            Self::Equal => "equal",
            Self::NotEqual => "not_equal",
            Self::Between => "between",
            Self::Outside => "outside",
            Self::CrossedAbove => "crossed_above",
            Self::CrossedBelow => "crossed_below",
        }
    }

    /// Returns whether the operator looks for a cross.
    pub fn crosses(self) -> bool {
        matches!(self, Self::CrossedAbove | Self::CrossedBelow)
    }

    /// Returns whether the operator compares with `value` and `value2`.
    pub fn range(self) -> bool {
        matches!(self, Self::Between | Self::Outside)
    }
}

/// Returns the default cross lookback.
fn one() -> i64 {
    1
}

/// A condition on a column (Python `ScreenFilter`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenFilter {
    /// A fixed column id or a value column's id.
    pub column: String,
    /// The operator.
    pub op: FilterOp,
    /// The number to compare with.
    #[serde(default)]
    pub value: Option<f64>,
    /// The upper bound of `between` and `outside`.
    #[serde(default)]
    pub value2: Option<f64>,
    /// Another column to compare with instead of `value`.
    #[serde(default)]
    pub against: Option<String>,
    /// For a cross, the bars it may be found on.
    #[serde(default = "one")]
    pub within: i64,
    /// Leaves out a column's bar that is still forming.
    #[serde(default)]
    pub closed: bool,
}

/// Evaluation order of a venue universe (Python `order_by`).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OrderBy {
    /// By instrument id.
    #[default]
    Symbol,
    /// Highest 24h turnover first.
    Turnover,
}

/// Returns the default instrument bound.
fn five_hundred() -> i64 {
    500
}

/// Returns the default bar count of value columns.
fn three_hundred() -> i64 {
    300
}

/// Body of `POST /v1/screens` (Python `ScreenInput`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenInput {
    /// The instruments to evaluate.
    pub universe: ScreenUniverse,
    /// Up to 15 value columns.
    #[serde(default)]
    pub columns: Vec<ScreenColumn>,
    /// Up to 20 filters, combined with AND.
    #[serde(default)]
    pub filters: Vec<ScreenFilter>,
    /// Most instruments evaluated.
    #[serde(default = "five_hundred")]
    pub max_symbols: i64,
    /// Order of a venue universe.
    #[serde(default)]
    pub order_by: OrderBy,
    /// Bars each value column's script reads.
    #[serde(default = "three_hundred")]
    pub history_bars: i64,
}

/// A value column pinned when its screen started (Python
/// `ScreenColumnPin`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ScreenColumnPin {
    /// Column id.
    pub column_id: String,
    /// Script id.
    pub script_id: String,
    /// Own script version, or 0 for a catalog script.
    pub version: i64,
    /// Exact source identity evaluated.
    pub source_hash: String,
    /// Column title.
    pub title: String,
    /// The script's role.
    pub kind: String,
    /// `python`, `pine` or `rust`.
    pub language: String,
    /// Timeframe of its bars.
    pub tf: String,
    /// The plot read, or None.
    pub plot: Option<String>,
    /// The alert condition read, or None.
    pub alertcondition: Option<String>,
    /// Effective inputs.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Plot names of the script's first successful evaluation.
    #[serde(default)]
    pub plots: Vec<String>,
}

/// An instrument that passed every filter (Python `ScreenRow`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ScreenRow {
    /// Instrument.
    pub instrument_id: String,
    /// The latest value of every fixed and value column by column id.
    pub values: Map<String, Value>,
}

/// An instrument a screen could not evaluate (Python `ScreenFailure`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ScreenFailure {
    /// Instrument.
    pub instrument_id: String,
    /// Reason.
    pub error: String,
}

/// Progress and results of a screen (Python `ScreenJob`), stored as the
/// `screen` rows of the scan job table.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ScreenJob {
    /// Opaque tenant-owned id.
    pub job_id: String,
    /// pending, running, complete, failed or cancelled.
    pub status: String,
    /// Submission time.
    pub created_at_ms: i64,
    /// The screen as submitted.
    pub request: ScreenInput,
    /// Every value column, pinned.
    #[serde(default)]
    pub columns: Vec<ScreenColumnPin>,
    /// Instruments selected.
    #[serde(default)]
    pub total: i64,
    /// Instruments evaluated so far.
    #[serde(default)]
    pub scanned: i64,
    /// Instruments of the universe before the bound.
    #[serde(default)]
    pub universe_count: i64,
    /// Evaluated instruments a filter left out.
    #[serde(default)]
    pub excluded: i64,
    /// Instruments that passed every filter.
    #[serde(default)]
    pub rows: Vec<ScreenRow>,
    /// Instruments without the data the screen needs.
    #[serde(default)]
    pub unavailable: Vec<ScreenFailure>,
    /// Instruments whose evaluation failed.
    #[serde(default)]
    pub errors: Vec<ScreenFailure>,
    /// Job-level error.
    #[serde(default)]
    pub error: Option<String>,
}

/// A venue's preset list (Python `ScreenPreset`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ScreenPreset {
    /// Preset id.
    pub preset_id: String,
    /// Venue of its instruments.
    pub venue: Venue,
    /// Display name.
    pub title: String,
    /// Instruments in order.
    pub instrument_ids: Vec<String>,
}

/// What the Terminal shows of a saved screen (Python `ScreenView.mode`).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    /// The standard screener.
    #[default]
    Standard,
    /// The Pine Screener.
    Pine,
}

/// Returns true, the default sort direction.
fn yes() -> bool {
    true
}

/// How the Terminal shows a saved screen (Python `ScreenView`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenView {
    /// Column the rows sort by, or None for evaluation order.
    #[serde(default)]
    pub sort_column: Option<String>,
    /// Whether the sort is descending.
    #[serde(default = "yes")]
    pub sort_descending: bool,
    /// Column ids not shown.
    #[serde(default)]
    pub hidden: Vec<String>,
    /// Standard or Pine Screener.
    #[serde(default)]
    pub mode: ViewMode,
}

impl Default for ScreenView {
    /// Returns the view of a setup saved without one.
    fn default() -> Self {
        Self {
            sort_column: None,
            sort_descending: true,
            hidden: Vec::new(),
            mode: ViewMode::Standard,
        }
    }
}

/// Body of `POST /v1/screener-setups` and `PUT .../{setup_id}` (Python
/// `ScreenerSetupInput`).
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScreenerSetupInput {
    /// Setup name.
    pub name: String,
    /// The screen.
    pub screen: ScreenInput,
    /// Sorting, hidden columns and mode.
    #[serde(default)]
    pub view: ScreenView,
    /// On `PUT`, the revision the change was made from.
    #[serde(default)]
    pub revision: Option<i64>,
}

/// A saved screen of a user (Python `ScreenerSetup`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ScreenerSetup {
    /// `ss_` and 16 hexadecimal digits.
    pub setup_id: String,
    /// Setup name.
    pub name: String,
    /// The screen.
    pub screen: ScreenInput,
    /// Sorting, hidden columns and mode.
    pub view: ScreenView,
    /// Grows by one on every change.
    pub revision: i64,
    /// Creation time.
    pub created_at_ms: i64,
    /// Time of the last change.
    pub updated_at_ms: i64,
}

/// Returns a 422 refusal with `message`.
fn refuse(message: impl Into<String>) -> V1Error {
    V1Error::validation(message)
}

/// Checks that `universe` names what its kind needs.
fn check_universe(universe: &ScreenUniverse) -> Result<(), V1Error> {
    let others = universe.venue.is_some() || universe.market_type.is_some();
    match universe.kind {
        UniverseKind::Watchlist => {
            if universe.watchlist_id.is_none() {
                return Err(refuse("a watchlist universe needs watchlist_id"));
            }
            if universe.preset_id.is_some() || others || !universe.query.is_empty() {
                return Err(refuse("a watchlist universe takes only watchlist_id"));
            }
        }
        UniverseKind::Preset => {
            if universe.preset_id.is_none() {
                return Err(refuse("a preset universe needs preset_id"));
            }
            if universe.watchlist_id.is_some() || others || !universe.query.is_empty() {
                return Err(refuse("a preset universe takes only preset_id"));
            }
        }
        UniverseKind::Venue => {
            if universe.venue.is_none() {
                return Err(refuse("a venue universe needs venue"));
            }
            if universe.watchlist_id.is_some() || universe.preset_id.is_some() {
                return Err(refuse(
                    "a venue universe takes venue, market_type and query",
                ));
            }
            if universe.query.chars().count() > 120 {
                return Err(refuse("query must have at most 120 characters"));
            }
        }
    }
    Ok(())
}

/// Returns whether `id` is 1 to 32 lowercase letters, digits or `_`,
/// starting with a letter.
fn valid_column_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && id.len() <= 32
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// Checks a plot or alertcondition `value` named `field`.
fn check_name(value: Option<&String>, field: &str) -> Result<(), V1Error> {
    if value.is_some_and(|name| !(1..=MAX_NAME).contains(&name.chars().count())) {
        return Err(refuse(format!(
            "{field} must have 1 to {MAX_NAME} characters"
        )));
    }
    Ok(())
}

/// Checks the value `columns`.
fn check_columns(columns: &[ScreenColumn]) -> Result<(), V1Error> {
    if columns.len() > MAX_COLUMNS {
        return Err(refuse(format!(
            "a screen has at most {MAX_COLUMNS} value columns"
        )));
    }
    let mut seen = HashSet::new();
    for (index, column) in columns.iter().enumerate() {
        let place = format!("columns[{index}]");
        if !valid_column_id(&column.column_id) {
            return Err(refuse(format!(
                "{place}.column_id must be 1 to 32 lowercase letters, digits or _, starting \
                 with a letter"
            )));
        }
        if FIXED_COLUMNS.contains(&column.column_id.as_str()) {
            return Err(refuse(format!(
                "{place}.column_id {} is a fixed column",
                column.column_id
            )));
        }
        if !seen.insert(column.column_id.as_str()) {
            return Err(refuse(format!(
                "column id {} is used twice",
                column.column_id
            )));
        }
        if !valid_script_ref(&column.script_id) {
            return Err(refuse(format!("{place}.script_id is not a script id")));
        }
        if column.version.is_some_and(|version| version < 1) {
            return Err(refuse(format!("{place}.version must be at least 1")));
        }
        if column.plot.is_some() && column.alertcondition.is_some() {
            return Err(refuse(format!(
                "{place} reads a plot or an alertcondition, not both"
            )));
        }
        check_name(column.plot.as_ref(), &format!("{place}.plot"))?;
        check_name(
            column.alertcondition.as_ref(),
            &format!("{place}.alertcondition"),
        )?;
        if column.title.chars().count() > MAX_NAME {
            return Err(refuse(format!(
                "{place}.title must have at most {MAX_NAME} characters"
            )));
        }
    }
    Ok(())
}

/// Checks `filters` against the `known` column ids.
fn check_filters(filters: &[ScreenFilter], known: &HashSet<&str>) -> Result<(), V1Error> {
    if filters.len() > MAX_FILTERS {
        return Err(refuse(format!(
            "a screen has at most {MAX_FILTERS} filters"
        )));
    }
    for (index, rule) in filters.iter().enumerate() {
        let place = format!("filters[{index}]");
        let op = rule.op.name();
        if !known.contains(rule.column.as_str()) {
            return Err(refuse(format!(
                "{place} reads an unknown column {}",
                rule.column
            )));
        }
        if rule.op.range() {
            if rule.against.is_some() {
                return Err(refuse(format!(
                    "{place} {op} compares with values, not a column"
                )));
            }
            let (Some(low), Some(high)) = (rule.value, rule.value2) else {
                return Err(refuse(format!("{place} {op} needs value and value2")));
            };
            if low > high {
                return Err(refuse(format!("{place} value must not exceed value2")));
            }
        } else {
            if rule.value2.is_some() {
                return Err(refuse(format!(
                    "{place} value2 belongs to between and outside"
                )));
            }
            if rule.value.is_none() && rule.against.is_none() {
                return Err(refuse(format!("{place} needs a value or another column")));
            }
            if rule.value.is_some() && rule.against.is_some() {
                return Err(refuse(format!(
                    "{place} compares with a value or a column, not both"
                )));
            }
            if let Some(against) = &rule.against
                && !known.contains(against.as_str())
            {
                return Err(refuse(format!(
                    "{place} compares with an unknown column {against}"
                )));
            }
        }
        if !(1..=MAX_WITHIN).contains(&rule.within) {
            return Err(refuse(format!(
                "{place}.within must be between 1 and {MAX_WITHIN}"
            )));
        }
        if rule.within > 1 && !rule.op.crosses() {
            return Err(refuse(format!(
                "{place}.within applies to crossed filters only"
            )));
        }
    }
    Ok(())
}

/// Returns the fixed and value column ids of `request`.
pub fn known_columns(request: &ScreenInput) -> HashSet<&str> {
    FIXED_COLUMNS
        .iter()
        .copied()
        .chain(
            request
                .columns
                .iter()
                .map(|column| column.column_id.as_str()),
        )
        .collect()
}

/// Applies a screen's limits in the order both services check them
/// (Python `check_screen`).
pub fn check_screen(request: &ScreenInput) -> Result<(), V1Error> {
    check_universe(&request.universe)?;
    if !(1..=MAX_SYMBOLS).contains(&request.max_symbols) {
        return Err(refuse(format!(
            "max_symbols must be between 1 and {MAX_SYMBOLS}"
        )));
    }
    if !(MIN_HISTORY..=MAX_HISTORY).contains(&request.history_bars) {
        return Err(refuse(format!(
            "history_bars must be between {MIN_HISTORY} and {MAX_HISTORY}"
        )));
    }
    check_columns(&request.columns)?;
    check_filters(&request.filters, &known_columns(request))
}

/// Strips a setup `name` and checks its length.
pub fn normalize_name(name: &str) -> Result<String, V1Error> {
    let stripped = name.trim();
    if !(1..=MAX_NAME).contains(&stripped.chars().count()) {
        return Err(refuse(format!("name must have 1 to {MAX_NAME} characters")));
    }
    Ok(stripped.to_owned())
}

/// Applies a setup's limits: its name, its screen, then its view (Python
/// `check_setup`); returns the stripped name.
pub fn check_setup(request: &ScreenerSetupInput) -> Result<String, V1Error> {
    let name = normalize_name(&request.name)?;
    check_screen(&request.screen)?;
    let view = &request.view;
    if view.hidden.len() > MAX_HIDDEN {
        return Err(refuse(format!(
            "view.hidden lists at most {MAX_HIDDEN} columns"
        )));
    }
    let known = known_columns(&request.screen);
    for column in view.hidden.iter().chain(view.sort_column.iter()) {
        if !known.contains(column.as_str()) {
            return Err(refuse(format!("view names an unknown column {column}")));
        }
    }
    Ok(name)
}

/// Tests the rules not covered by the goldens.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Parses a screen.
    fn screen(value: Value) -> ScreenInput {
        serde_json::from_value(value).unwrap()
    }

    /// Accepts a valid screen and echoes it with every default.
    #[test]
    fn accepts_and_echoes_a_screen() {
        let request = screen(json!({
            "universe": {"kind": "preset", "preset_id": "demo-all"},
            "columns": [{"column_id": "rsi", "script_id": "builtin:rsi"}],
            "filters": [{"column": "rsi", "op": "crossed_above", "value": 50, "within": 3}],
        }));
        check_screen(&request).unwrap();
        let echoed = serde_json::to_value(&request).unwrap();
        assert_eq!(echoed["columns"][0]["tf"], "1d");
        assert_eq!(echoed["filters"][0]["value"].as_f64(), Some(50.0));
        assert_eq!(echoed["max_symbols"], 500);
        assert_eq!(echoed["order_by"], "symbol");
    }

    /// Column ids are lowercase slugs of at most 32 characters.
    #[test]
    fn checks_column_ids() {
        assert!(valid_column_id("rsi_14"));
        assert!(!valid_column_id("1rsi"));
        assert!(!valid_column_id(""));
        assert!(!valid_column_id(&"a".repeat(33)));
    }
}
