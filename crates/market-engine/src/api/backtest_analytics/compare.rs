// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The strategy race (`POST /v1/backtests/compare`): the port of the
//! Python Market service's `joseph/scripts/compare.py`, which ports
//! TradingMCP's `compare_strategies`.
//!
//! It runs each requested strategy through the platform's normal
//! batched run path -- one fetch of the same candles, every strategy
//! filling on the platform broker -- then ranks the results by the same
//! rule TradingMCP uses. A strategy that never traded reports a 0%
//! return, which would otherwise outrank every strategy that traded and
//! lost in a falling market, so strategies with trades rank first by
//! return and the rest go last and can never be the winner. The
//! analytics bundle of each row comes from the native
//! `joseph-backtest-analytics` crate, the way the Python service's
//! Rust-backed metrics provider computes it.

use super::bundle::Point;
use crate::{
    api::{V1, auth::Principal, error::V1Error, scripts::host},
    scripts::{
        models::{ScriptBatchItem, ScriptBatchRun, ScriptResult, ScriptRun},
        source_bars,
    },
};
use joseph_backtest_analytics::bundle::compute_bundle_from_json;
use joseph_contracts::Timeframe;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;

/// The batched run path's ceiling on the studies of one request
/// (Python `compare.MAX_COMPARE_STRATEGIES`).
pub const MAX_COMPARE_STRATEGIES: usize = 16;
/// TradingMCP's default starting capital.
pub const DEFAULT_INITIAL_CAPITAL: f64 = 10_000.0;
/// TradingMCP's default commission, percent of value per side.
pub const DEFAULT_COMMISSION_PCT: f64 = 0.1;
/// TradingMCP's default slippage, percent of price per side.
pub const DEFAULT_SLIPPAGE_PCT: f64 = 0.05;
/// The largest cost percentage the run settings carry (1000 basis
/// points).
pub const MAX_COST_PCT: f64 = 10.0;
/// The nine classic strategy catalog ids the race runs by default
/// (Python `classic.DEFAULT_COMPARE_IDS`).
pub const DEFAULT_COMPARE_IDS: [&str; 9] = [
    "plugin:classic:classic_rsi",
    "plugin:classic:classic_bollinger",
    "plugin:classic:classic_macd",
    "plugin:classic:classic_ema_cross",
    "plugin:classic:classic_supertrend",
    "plugin:classic:classic_donchian",
    "plugin:classic:classic_rsi_pullback",
    "plugin:classic:classic_keltner_breakout",
    "plugin:classic:classic_triple_ema",
];
/// The strategies whose SMA200 warmup exceeds typical fold sizes
/// (Python `classic.SMA200_STRATEGIES`).
pub const SMA200_STRATEGIES: [&str; 2] = ["classic_rsi_pullback", "classic_triple_ema"];
/// Bars the SMA200 strategies need to produce signals (Python
/// `classic.SMA200_MIN_BARS`).
pub const SMA200_MIN_BARS: i64 = 220;

/// Display labels per catalog id, ported from TradingMCP's labels
/// (Python `compare.STRATEGY_LABELS`).
pub const STRATEGY_LABELS: [(&str, &str); 9] = [
    ("plugin:classic:classic_rsi", "RSI Oversold/Overbought"),
    (
        "plugin:classic:classic_bollinger",
        "Bollinger Band Mean Reversion",
    ),
    ("plugin:classic:classic_macd", "MACD Crossover"),
    (
        "plugin:classic:classic_ema_cross",
        "EMA 20/50 Golden/Death Cross",
    ),
    (
        "plugin:classic:classic_supertrend",
        "Supertrend (ATR-based Trend)",
    ),
    (
        "plugin:classic:classic_donchian",
        "Donchian Channel Breakout",
    ),
    (
        "plugin:classic:classic_rsi_pullback",
        "RSI Pullback in Uptrend",
    ),
    (
        "plugin:classic:classic_keltner_breakout",
        "Keltner Channel Breakout",
    ),
    (
        "plugin:classic:classic_triple_ema",
        "EMA Cross with SMA200 Filter",
    ),
];

/// Returns the label of `script_id`, or the id itself.
pub fn strategy_label(script_id: &str) -> String {
    STRATEGY_LABELS
        .iter()
        .find(|(id, _)| *id == script_id)
        .map_or(script_id.to_owned(), |(_, label)| (*label).to_owned())
}

/// Scales a commission percentage into the run's basis points (Python
/// `_race.commission_bps`).
pub fn commission_bps(commission_pct: f64) -> f64 {
    commission_pct * 100.0
}

/// Scales a slippage percentage into the run's basis points (Python
/// `_race.slippage_bps`).
pub fn slippage_bps(slippage_pct: f64) -> f64 {
    slippage_pct * 100.0
}

/// Checks a capital and cost triple against the run settings' range
/// (Python `_race.validate_costs`); `None` when every value is in
/// range.
pub fn validate_costs(
    initial_capital: f64,
    commission_pct: f64,
    slippage_pct: f64,
) -> Option<String> {
    if !initial_capital.is_finite() || initial_capital <= 0.0 {
        return Some(format!(
            "initial_capital must be finite and positive, got {}",
            py_float(initial_capital)
        ));
    }
    if !(0.0..=MAX_COST_PCT).contains(&commission_pct) {
        return Some(format!(
            "commission_pct must be between 0 and {}, got {}",
            py_float(MAX_COST_PCT),
            py_float(commission_pct)
        ));
    }
    if !(0.0..=MAX_COST_PCT).contains(&slippage_pct) {
        return Some(format!(
            "slippage_pct must be between 0 and {}, got {}",
            py_float(MAX_COST_PCT),
            py_float(slippage_pct)
        ));
    }
    None
}

/// Formats one float the way Python's `repr` does for the messages
/// above: whole values keep a `.0`, the rest print as-is.
fn py_float(value: f64) -> String {
    if !value.is_finite() {
        return if value.is_nan() {
            "nan".to_owned()
        } else if value > 0.0 {
            "inf".to_owned()
        } else {
            "-inf".to_owned()
        };
    }
    let text = format!("{value}");
    if text.contains('.') || text.contains('e') {
        text
    } else {
        format!("{text}.0")
    }
}

/// One strategy's ranked result (Python `compare.LeaderboardRow`).
#[derive(Clone, Debug, Default, Serialize)]
pub struct LeaderboardRow {
    /// The catalog id that ran.
    pub strategy: String,
    /// Display label.
    pub strategy_label: String,
    /// Net return over the run, percent.
    pub total_return_pct: f64,
    /// Share of trades that closed green.
    pub win_rate_pct: f64,
    /// Closed and open trades of the run.
    pub total_trades: i64,
    /// Gross profit over gross loss; null when undefined.
    pub profit_factor: Option<f64>,
    /// The report's Sharpe; null when undefined.
    pub sharpe_ratio: Option<f64>,
    /// Net profit over the max drawdown; null if absent.
    pub calmar_ratio: Option<f64>,
    /// The report's max equity drawdown, percent.
    pub max_drawdown_pct: Option<f64>,
    /// 1-based leaderboard position.
    pub rank: usize,
    /// The metrics contract bundle of the run; null when no metrics
    /// provider is wired or the run failed.
    pub analytics: Option<Value>,
}

/// One strategy the race could not run (Python
/// `compare.CompareService.compare`'s failed entries).
#[derive(Serialize)]
pub struct FailedEntry {
    /// The strategy that could not run.
    pub script_id: String,
    /// Why it could not run.
    pub error: String,
}

/// A race's leaderboard (Python `compare.CompareResponse`).
#[derive(Serialize)]
pub struct CompareResponse {
    /// The raced instrument.
    pub instrument_id: String,
    /// The bar resolution.
    pub timeframe: String,
    /// Bars every strategy ran on; null when no run succeeded.
    pub bars_analyzed: Option<i64>,
    /// The starting cash.
    pub initial_capital: f64,
    /// The per-side commission, percent.
    pub commission_pct: f64,
    /// The per-side slippage, percent.
    pub slippage_pct: f64,
    /// The best strategy that traded, else null.
    pub winner: Option<String>,
    /// The ranked rows, best first.
    pub ranking: Vec<LeaderboardRow>,
    /// Strategies that could not run, with their reason.
    pub failed: Vec<FailedEntry>,
    /// Short-history and no-trade notes, else null.
    pub warnings: Option<String>,
}

/// TradingMCP-style capital and cost knobs of a race (Python
/// `compare.CompareSettings`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareSettings {
    /// Starting simulated cash, in quote units.
    #[serde(default = "default_capital")]
    pub initial_capital: f64,
    /// Commission, percent of value per side.
    #[serde(default = "default_commission")]
    pub commission_pct: f64,
    /// Slippage, percent of price per side.
    #[serde(default = "default_slippage")]
    pub slippage_pct: f64,
}

/// Default starting capital.
fn default_capital() -> f64 {
    DEFAULT_INITIAL_CAPITAL
}

/// Default commission.
fn default_commission() -> f64 {
    DEFAULT_COMMISSION_PCT
}

/// Default slippage.
fn default_slippage() -> f64 {
    DEFAULT_SLIPPAGE_PCT
}

/// One race: several strategies, one instrument, one set of bars
/// (Python `compare.CompareRequest`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareRequest {
    /// Canonical venue:market:symbol identifier.
    pub instrument_id: String,
    /// Bar resolution such as `1d`.
    pub timeframe: String,
    /// Maximum closed bars, two through five thousand.
    #[serde(default = "default_limit")]
    pub limit: u64,
    /// Optional inclusive UTC epoch millisecond lower boundary.
    #[serde(default)]
    pub from_ms: Option<u64>,
    /// Optional exclusive UTC epoch millisecond upper boundary.
    #[serde(default)]
    pub to_ms: Option<u64>,
    /// Strategies to race; the nine classic ids by default.
    #[serde(default)]
    pub script_ids: Option<Vec<String>>,
    /// Input overrides shared by every strategy.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Capital and cost knobs.
    #[serde(default = "default_settings")]
    pub settings: CompareSettings,
    /// Optional benchmark symbol; when set, each row's analytics
    /// bundle carries the benchmark-relative metrics. Strategies only.
    #[serde(default)]
    pub benchmark_instrument: Option<String>,
}

/// Default bars.
fn default_limit() -> u64 {
    5_000
}

/// Default capital and cost knobs.
fn default_settings() -> CompareSettings {
    CompareSettings {
        initial_capital: DEFAULT_INITIAL_CAPITAL,
        commission_pct: DEFAULT_COMMISSION_PCT,
        slippage_pct: DEFAULT_SLIPPAGE_PCT,
    }
}

impl CompareRequest {
    /// Applies the Python model's bounds.
    ///
    /// # Errors
    ///
    /// Returns the 422 `VALIDATION_FAILED` of the first broken field.
    pub fn check(&self) -> Result<Timeframe, V1Error> {
        use crate::api::error::V1Error;
        use crate::scripts::models::{
            check_inputs_size, parse_tf, valid_instrument_id, valid_script_ref,
        };
        let mut fields: Vec<(String, &'static str)> = Vec::new();
        if !valid_instrument_id(&self.instrument_id) {
            fields.push(("body.instrument_id".into(), "String should match pattern"));
        }
        if !(2..=5_000).contains(&self.limit) {
            fields.push(("body.limit".into(), "Input should be between 2 and 5000"));
        }
        if let Some(script_ids) = &self.script_ids {
            for (index, script_id) in script_ids.iter().enumerate() {
                if !valid_script_ref(script_id) {
                    fields.push((
                        format!("body.script_ids[{index}]"),
                        "String should match pattern",
                    ));
                }
            }
        }
        if !(self.settings.initial_capital.is_finite()
            && self.settings.initial_capital > 0.0
            && self.settings.initial_capital <= 1e12)
        {
            if !self.settings.initial_capital.is_finite() || self.settings.initial_capital <= 0.0 {
                fields.push((
                    "body.settings.initial_capital".into(),
                    "Input should be greater than 0",
                ));
            } else {
                fields.push((
                    "body.settings.initial_capital".into(),
                    "Input should be less than or equal to 1000000000000",
                ));
            }
        }
        if let Some(benchmark) = &self.benchmark_instrument
            && !valid_instrument_id(benchmark)
        {
            fields.push((
                "body.benchmark_instrument".into(),
                "String should match pattern",
            ));
        }
        if let Some((field, message)) = fields.first() {
            return Err(
                V1Error::validation("The request is invalid.").with_field(field.clone(), *message)
            );
        }
        check_inputs_size(&self.inputs)?;
        parse_tf(&self.timeframe, "body.timeframe")
    }
}

/// Ranks leaderboard rows the way TradingMCP's compare does (Python
/// `compare.rank_results`): strategies that traded rank first by total
/// return (highest first); strategies with no trades go last and are
/// never the winner. Each row gains a 1-based `rank`.
pub fn rank_results(rows: &mut [LeaderboardRow]) {
    rows.sort_by(|left, right| {
        (right.total_trades > 0)
            .cmp(&(left.total_trades > 0))
            .then_with(|| {
                right
                    .total_return_pct
                    .partial_cmp(&left.total_return_pct)
                    .unwrap_or(Ordering::Equal)
            })
    });
    for (index, row) in rows.iter_mut().enumerate() {
        row.rank = index + 1;
    }
}

/// Names the winning strategy, or None when nothing traded (Python
/// `compare.pick_winner`).
pub fn pick_winner(rows: &[LeaderboardRow]) -> Option<String> {
    rows.iter()
        .find(|row| row.total_trades > 0)
        .map(|row| row.strategy.clone())
}

/// Writes the no-trade and short-history warnings, or None (Python
/// `compare.build_warnings`).
pub fn build_warnings(
    rows: &[LeaderboardRow],
    bars_analyzed: Option<i64>,
    script_ids: &[String],
) -> Option<String> {
    let mut notes: Vec<String> = Vec::new();
    let short: Vec<&str> = script_ids
        .iter()
        .filter(|script_id| {
            SMA200_STRATEGIES.contains(&script_id.as_str())
                || script_id
                    .strip_prefix("plugin:classic:")
                    .is_some_and(|rest| SMA200_STRATEGIES.contains(&rest))
        })
        .map(String::as_str)
        .collect();
    if let Some(bars) = bars_analyzed
        && bars < SMA200_MIN_BARS
        && !short.is_empty()
    {
        let mut names: Vec<&str> = short.to_vec();
        names.sort();
        notes.push(format!(
            "Strategies {} need \u{2265}{SMA200_MIN_BARS} bars (SMA200 warmup) to produce signals; their zero-trade results are not meaningful.",
            names.join(", ")
        ));
    }
    let no_trades: Vec<&str> = rows
        .iter()
        .filter(|row| row.total_trades == 0)
        .map(|row| row.strategy.as_str())
        .collect();
    if !no_trades.is_empty() {
        notes.push(format!(
            "No trades in this period: {}. Strategies without trades rank last and can't be the winner.",
            no_trades.join(", ")
        ));
    }
    if notes.is_empty() {
        None
    } else {
        Some(notes.join(" "))
    }
}

/// Races the classic strategies on one instrument (Python
/// `CompareService.compare`): every requested strategy runs through the
/// batched path over one fetch of the same candles, and the results are
/// ranked by the TradingMCP rule.
///
/// # Errors
///
/// Returns 422 `VALIDATION_FAILED` on an over-long strategy list or an
/// out-of-range capital or cost, and whatever the batched run path
/// answers when the candles cannot be fetched.
pub async fn compare_race(
    v1: &V1,
    principal: &Principal,
    request: &CompareRequest,
) -> Result<Value, V1Error> {
    let script_ids: Vec<String> = request.script_ids.clone().unwrap_or_else(|| {
        DEFAULT_COMPARE_IDS
            .iter()
            .map(|id| id.to_string())
            .collect()
    });
    if script_ids.len() > MAX_COMPARE_STRATEGIES {
        return Err(V1Error::validation(format!(
            "compare runs at most {MAX_COMPARE_STRATEGIES} strategies, got {}",
            script_ids.len()
        )));
    }
    if let Some(err) = validate_costs(
        request.settings.initial_capital,
        request.settings.commission_pct,
        request.settings.slippage_pct,
    ) {
        return Err(V1Error::validation(err));
    }
    let scripts = host(v1)?;
    let tf = parse_timeframe(&request.timeframe)?;
    let batch = ScriptBatchRun {
        version: None,
        instrument_id: request.instrument_id.clone(),
        tf: request.timeframe.clone(),
        limit: request.limit,
        from_ms: request.from_ms,
        to_ms: request.to_ms,
        window_from_ms: None,
        include_open: false,
        inputs: request.inputs.clone(),
        initial_equity: request.settings.initial_capital,
        commission_bps: commission_bps(request.settings.commission_pct),
        slippage_bps: slippage_bps(request.settings.slippage_pct),
        strategy_properties: None,
        currency_rates: None,
        benchmark_instrument: request.benchmark_instrument.clone(),
        persist: false,
        runs: script_ids
            .iter()
            .map(|script_id| ScriptBatchItem {
                script_id: script_id.clone(),
                version: None,
                inputs: Map::new(),
                base_etag: None,
            })
            .collect(),
    };
    let entries = scripts
        .run_batch(v1, &principal.tenant_id, &batch, tf)
        .await?;
    let mut rows: Vec<LeaderboardRow> = Vec::new();
    let mut failed: Vec<FailedEntry> = Vec::new();
    let mut bars_analyzed: Option<i64> = None;
    for entry in &entries {
        let Some(result) = &entry.result else {
            failed.push(FailedEntry {
                script_id: entry.script_id.clone(),
                error: entry.error.clone().unwrap_or_default(),
            });
            continue;
        };
        if bars_analyzed.is_none() {
            bars_analyzed = Some(i64::try_from(result.bars_count).unwrap_or(i64::MAX));
        }
        let analytics = row_analytics(v1, request, tf, &entry.script_id, result).await;
        match analytics {
            Ok(analytics) => rows.push(leaderboard_row(&entry.script_id, result, analytics)),
            Err(err) => failed.push(FailedEntry {
                script_id: entry.script_id.clone(),
                error: err.message().to_owned(),
            }),
        }
    }
    rank_results(&mut rows);
    let warnings = build_warnings(&rows, bars_analyzed, &script_ids);
    serde_json::to_value(CompareResponse {
        instrument_id: request.instrument_id.clone(),
        timeframe: request.timeframe.clone(),
        bars_analyzed,
        initial_capital: request.settings.initial_capital,
        commission_pct: request.settings.commission_pct,
        slippage_pct: request.settings.slippage_pct,
        winner: pick_winner(&rows),
        ranking: rows,
        failed,
        warnings,
    })
    .map_err(|err| {
        eprintln!("compare response serialization failed: {err}");
        V1Error::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "An unexpected error occurred.",
            false,
        )
    })
}

/// Maps one strategy run's metrics onto a leaderboard row (Python
/// `compare._leaderboard_row`).
fn leaderboard_row(
    script_id: &str,
    result: &ScriptResult,
    analytics: Option<Value>,
) -> LeaderboardRow {
    let metrics = &result.metrics;
    LeaderboardRow {
        strategy: script_id.to_owned(),
        strategy_label: strategy_label(script_id).to_owned(),
        total_return_pct: metrics.get("return_pct").copied().unwrap_or(0.0),
        win_rate_pct: metrics.get("win_rate_pct").copied().unwrap_or(0.0),
        total_trades: metrics.get("trade_count").map_or(0, |value| *value as i64),
        profit_factor: metrics.get("profit_factor").copied(),
        sharpe_ratio: metrics.get("sharpe").copied(),
        calmar_ratio: metrics.get("return_of_max_drawdown").copied(),
        max_drawdown_pct: metrics.get("max_drawdown_pct").copied(),
        rank: 0,
        analytics,
    }
}

/// Parses a timeframe token with the run model's field name.
fn parse_timeframe(raw: &str) -> Result<Timeframe, V1Error> {
    crate::scripts::models::parse_tf(raw, "body.timeframe")
}

/// Computes one row's analytics bundle the way the Python service's
/// Rust-backed metrics provider does: the run's equity curve becomes
/// simple returns, the native crate computes the contract bundle, and
/// the reply's series are adapted to the contract's shape.
///
/// # Errors
///
/// Returns the 422 the Python provider raises when the run carries no
/// equity curve or the crate rejects the request.
async fn row_analytics(
    v1: &V1,
    request: &CompareRequest,
    tf: Timeframe,
    script_id: &str,
    result: &ScriptResult,
) -> Result<Option<Value>, V1Error> {
    let equity: Vec<Point> = result
        .equity_curve
        .iter()
        .filter_map(|point| point.value.map(|value| (point.time_ms, value)))
        .collect();
    let (returns, timestamps) = returns_and_timestamps(&equity);
    if returns.is_empty() {
        return Err(V1Error::validation(
            "analytics request carries no equity curve to compute returns from",
        ));
    }
    let tf_seconds = (crate::scripts::duration_ms(tf) / 1000) as i64;
    let end_ms = equity.last().map_or(0, |point| point.0);
    let calendar = if end_ms > 0 {
        calendar_periods_per_year(&request.instrument_id, tf, end_ms)
    } else {
        None
    };
    let periods_per_year = calendar
        .or_else(|| {
            if tf_seconds > 0 {
                Some((365 * 24 * 60 * 60 / tf_seconds).max(1))
            } else {
                None
            }
        })
        .unwrap_or(252);
    let benchmark = benchmark_series(v1, request, tf, &equity).await?;
    let mut payload = json!({
        "returns": returns,
        "timestamps": timestamps,
        "periods_per_year": periods_per_year,
        "rf": 0.0_f64,
    });
    if let Some((bench_returns, bench_timestamps)) = benchmark
        && !bench_returns.is_empty()
    {
        payload["benchmark"] = json!(bench_returns);
        payload["benchmark_timestamps"] = json!(bench_timestamps);
    }
    let start = equity
        .first()
        .map_or(String::new(), |point| iso_date(point.0));
    let end = equity
        .last()
        .map_or(String::new(), |point| iso_date(point.0));
    let bar_seconds = if tf_seconds > 0 {
        tf_seconds
    } else {
        derive_bar_seconds(&equity)
    };
    payload["meta"] = json!({
        "symbol": request.instrument_id,
        "strategy_id": script_id,
        "bars": if result.bars_count > 0 { result.bars_count as i64 } else { equity.len() as i64 },
        "bar_seconds": bar_seconds,
        "periods_per_year": if periods_per_year > 0 { periods_per_year } else { derive_periods_per_year(bar_seconds) },
        "benchmark_symbol": request.benchmark_instrument,
        "start": start,
        "end": end,
        "currency": "USD",
    });
    let parsed = match compute_bundle_from_json(&payload.to_string()) {
        Ok(parsed) => parsed,
        Err(err) => {
            return Err(V1Error::validation(format!(
                "rust analytics rejected the request: {err}"
            )));
        }
    };
    Ok(Some(convert_series(parsed, &payload["meta"])))
}

/// Converts `(time_ms, value)` points to simple returns and times
/// (Python `analytics_rust._returns_and_timestamps`): the first point
/// seeds the curve; every later point contributes
/// `value / previous - 1` labeled with its own bar time.
fn returns_and_timestamps(points: &[Point]) -> (Vec<f64>, Vec<String>) {
    let mut returns = Vec::new();
    let mut timestamps = Vec::new();
    let mut previous: Option<f64> = None;
    for &(time_ms, value) in points {
        if let Some(previous) = previous {
            returns.push(value / previous - 1.0);
            timestamps.push(timestamp_text(time_ms));
        }
        previous = Some(value);
    }
    (returns, timestamps)
}

/// Adapts the crate's reply to the contract's shape (Python
/// `analytics_rust._convert_series`): echoed timestamp strings become
/// epoch milliseconds, null-valued points and months are dropped, the
/// additive `drawdown_details` field is removed and `meta` comes from
/// the request.
fn convert_series(mut parsed: Value, meta: &Value) -> Value {
    if let Some(series) = parsed.get_mut("series").and_then(Value::as_object_mut) {
        for key in ["equity", "benchmark_equity", "drawdown", "rolling_sharpe"] {
            let Some(points) = series.get_mut(key).and_then(Value::as_array_mut) else {
                continue;
            };
            points.retain(|point| {
                point
                    .as_array()
                    .is_none_or(|pair| pair.len() == 2 && !pair[1].is_null())
            });
            for point in points.iter_mut() {
                if let Some(pair) = point.as_array_mut()
                    && let Some(Value::String(stamp)) = pair.first()
                {
                    let stamp = stamp.clone();
                    let epoch = epoch_ms(&stamp).unwrap_or_default();
                    pair[0] = json!(epoch);
                }
            }
        }
        if let Some(monthly) = series
            .get_mut("monthly_returns")
            .and_then(|value| value.as_object_mut())
        {
            monthly.retain(|_, value| !value.is_null());
        }
    }
    if let Some(object) = parsed.as_object_mut() {
        object.remove("drawdown_details");
        object.insert("meta".into(), meta.clone());
    }
    parsed
}

/// Derives the bar length from the curve's first timestamp gap
/// (Python `analytics_rust._derive_bar_seconds`).
fn derive_bar_seconds(points: &[Point]) -> i64 {
    if points.len() >= 2 {
        let gap_ms = points[1].0 - points[0].0;
        if gap_ms > 0 {
            return ((gap_ms as f64 / 1000.0).round() as i64).max(1);
        }
    }
    24 * 60 * 60
}

/// Annualizes a bar length on the engine's 24/7 calendar (Python
/// `analytics_rust._derive_periods_per_year`).
fn derive_periods_per_year(bar_seconds: i64) -> i64 {
    ((365 * 24 * 60 * 60 + bar_seconds / 2) / bar_seconds.max(1)).max(1)
}

/// Fetches the benchmark's closes aligned with the equity curve's
/// timestamps: the last benchmark close at or before each bar time,
/// carrying the benchmark's first close forward (the run path's
/// `benchmark_context` alignment).
async fn benchmark_series(
    v1: &V1,
    request: &CompareRequest,
    tf: Timeframe,
    equity: &[Point],
) -> Result<Option<(Vec<f64>, Vec<String>)>, V1Error> {
    let Some(instrument_id) = &request.benchmark_instrument else {
        return Ok(None);
    };
    let base = ScriptRun {
        version: None,
        instrument_id: instrument_id.clone(),
        tf: request.timeframe.clone(),
        limit: request.limit,
        from_ms: request.from_ms,
        to_ms: request.to_ms,
        window_from_ms: None,
        include_open: false,
        inputs: Map::new(),
        initial_equity: 10_000.0,
        commission_bps: 0.0,
        slippage_bps: 0.0,
        strategy_properties: None,
        currency_rates: None,
        benchmark_instrument: None,
        persist: false,
    };
    let batch = crate::scripts::history(
        v1,
        instrument_id,
        tf,
        request.from_ms,
        request.to_ms,
        request.limit,
    )
    .await?;
    let bars = source_bars(&batch, &base);
    if bars.bars.is_empty() {
        return Err(V1Error::missing_data(format!(
            "no {instrument_id} bars are available for the benchmark"
        )));
    }
    let times: Vec<i64> = bars
        .bars
        .iter()
        .map(|bar| bar["time_ms"].as_i64().unwrap_or_default())
        .collect();
    let closes: Vec<f64> = bars
        .bars
        .iter()
        .map(|bar| bar["close"].as_f64().unwrap_or_default())
        .collect();
    let aligned: Vec<f64> = equity
        .iter()
        .map(|&(time, _)| {
            let index = times
                .partition_point(|bar_time| *bar_time <= time)
                .saturating_sub(1)
                .min(closes.len() - 1);
            closes[index]
        })
        .collect();
    let (bench_returns, bench_timestamps) = returns_and_timestamps(
        &equity
            .iter()
            .zip(aligned.iter())
            .map(|(&(time, _), close)| (time, *close))
            .collect::<Vec<Point>>(),
    );
    Ok(Some((bench_returns, bench_timestamps)))
}

/// Returns the annual bar count on the instrument's session calendar
/// (Python `analytics.calendar_periods_per_year`).
fn calendar_periods_per_year(instrument_id: &str, tf: Timeframe, end_ms: i64) -> Option<i64> {
    let instrument: joseph_contracts::Instrument = instrument_id.parse().ok()?;
    let calendar = joseph_market_core::calendar::for_instrument(&instrument)?;
    if end_ms < 0 {
        return None;
    }
    let start_ms = end_ms.checked_sub(365 * 24 * 60 * 60 * 1000)?;
    if start_ms < 0 {
        return None;
    }
    let bars = calendar.bars_between(tf, start_ms as u64, end_ms as u64);
    if bars > 0 { Some(bars as i64) } else { None }
}

/// Formats UTC epoch milliseconds as a `YYYY-MM-DD HH:MM:SS` string
/// (Python `analytics_rust._format_timestamp`).
fn timestamp_text(time_ms: i64) -> String {
    let (year, month, day, hour, minute, second) = utc_parts(time_ms);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// Formats epoch milliseconds as a UTC `YYYY-MM-DD` date (Python
/// `analytics._iso_date`).
fn iso_date(time_ms: i64) -> String {
    let (year, month, day, _, _, _) = utc_parts(time_ms);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Splits epoch milliseconds into UTC calendar parts.
fn utc_parts(time_ms: i64) -> (i64, i64, i64, i64, i64, i64) {
    let secs = time_ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let secs_of_day = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (
        year,
        month,
        day,
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    )
}

/// Parses a crate timestamp string into UTC epoch milliseconds
/// (Python `analytics_rust._epoch_ms`).
fn epoch_ms(stamp: &str) -> Option<i64> {
    let text = stamp.trim();
    let (date, time) = if let Some((date, time)) = text.split_once('T') {
        (date, Some(time))
    } else if let Some((date, time)) = text.split_once(' ') {
        (date, Some(time))
    } else {
        (text, None)
    };
    let mut parts = date.split('-');
    let (year, month, day): (i64, i64, i64) = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    if !(1..=12).contains(&month) {
        return None;
    }
    let (hour, minute, second) = match time {
        Some(time) => {
            let mut parts = time.split(':');
            let hour = parts.next().and_then(|text| text.parse().ok()).unwrap_or(0);
            let minute = parts.next().and_then(|text| text.parse().ok()).unwrap_or(0);
            let second = parts
                .next()
                .and_then(|text| text.split('.').next())
                .and_then(|text| text.parse().ok())
                .unwrap_or(0);
            (hour, minute, second)
        }
        None => (0, 0, 0),
    };
    // Days-from-civil to epoch days (the inverse of the parts split).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400_000 + (hour * 3600 + minute * 60 + second) * 1000)
}
