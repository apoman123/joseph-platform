// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Walk-forward validation of one classic strategy: folds and a
//! verdict (`POST /v1/backtests/walk-forward`). The port of the Python
//! Market service's `joseph/scripts/walk_forward.py`, which ports
//! TradingMCP's `walk_forward_backtest`.
//!
//! It splits the history into `n_splits` folds, runs the strategy
//! in-sample (train) and out-of-sample (test) on each, and scores how
//! well the test window held up against the train window. The
//! robustness score, the fold mechanics and the ROBUST / MODERATE /
//! WEAK / OVERFITTED verdict bands are ported exactly. Each slice runs
//! through the platform's normal run path with the strategy's warmup
//! history in front of it, so only trades opened inside the slice
//! count; a test window with less history than the strategy needs to
//! warm up is flagged `insufficient_data` and left out of the average.
//! The two SMA200 strategies are refused: their warmup exceeds typical
//! fold sizes.

use super::compare::{SMA200_STRATEGIES, validate_costs};
use crate::{
    api::{V1, auth::Principal, error::V1Error, scripts::host},
    scripts::{
        models::{ScriptRun, parse_tf},
        source_bars,
    },
};
use joseph_contracts::Timeframe;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// TradingMCP's default fold count.
pub const DEFAULT_N_SPLITS: i64 = 3;
/// The largest fold count the fold mechanics support.
pub const MAX_N_SPLITS: i64 = 10;
/// TradingMCP's smallest train share of a fold.
pub const MIN_TRAIN_RATIO: f64 = 0.5;
/// TradingMCP's largest train share of a fold.
pub const MAX_TRAIN_RATIO: f64 = 0.9;
/// TradingMCP's default annual risk-free rate for the Sharpe ratio.
pub const DEFAULT_RISK_FREE: f64 = 0.04;
/// A train window smaller than this cannot be scored.
pub const MIN_TRAIN_CANDLES: i64 = 20;
/// A test window smaller than this cannot be scored.
pub const MIN_TEST_CANDLES: i64 = 5;
/// The ported caveat that the score is regime consistency, not tuning
/// (Python `walk_forward.CAVEAT`).
pub const CAVEAT: &str = "No parameters are optimised on the train window (fixed defaults run on both slices), so this score measures regime consistency across windows, not parameter overfitting in the classical sense.";

/// The bars each strategy needs before its slowest indicator trades,
/// ported from TradingMCP's `_STRATEGY_WARMUP_BARS` (Python
/// `classic.WARMUP_BARS`); a strategy outside the table warms up in 20.
pub const WARMUP_BARS: [(&str, i64); 9] = [
    ("classic_rsi", 14),
    ("classic_bollinger", 20),
    ("classic_macd", 35),
    ("classic_ema_cross", 50),
    ("classic_supertrend", 10),
    ("classic_donchian", 20),
    ("classic_rsi_pullback", 200),
    ("classic_keltner_breakout", 20),
    ("classic_triple_ema", 200),
];

/// Returns the warmup bars `script_id` needs (its id without the
/// `plugin:classic:` prefix, 20 for a strategy outside the table).
pub fn warmup_bars(script_id: &str) -> i64 {
    let short = script_id
        .strip_prefix("plugin:classic:")
        .unwrap_or(script_id);
    WARMUP_BARS
        .iter()
        .find(|(id, _)| *id == short)
        .map_or(20, |(_, bars)| *bars)
}

/// One fold's boundaries (Python `walk_forward.split_folds`' dicts).
#[derive(Clone, Copy, Debug)]
pub struct Fold {
    /// 1-based fold number.
    pub fold: i64,
    /// Inclusive first bar index.
    pub start: i64,
    /// Exclusive last bar index.
    pub end: i64,
    /// The train/test boundary index.
    pub split: i64,
    /// Inclusive first test bar index.
    pub test_start: i64,
    /// Train window bar count.
    pub train_candles: i64,
    /// Test window bar count.
    pub test_candles: i64,
}

/// Splits the bar count into fold boundaries the way TradingMCP does
/// (Python `walk_forward.split_folds`): each fold is
/// `n_bars // n_splits` bars (the last takes the remainder), split into
/// a train head and a test tail by `train_ratio`. Folds whose train or
/// test window is too small to score are skipped.
pub fn split_folds(n_bars: i64, n_splits: i64, train_ratio: f64) -> Vec<Fold> {
    let fold_size = n_bars / n_splits;
    let mut folds = Vec::new();
    for fold_index in 0..n_splits {
        let start = fold_index * fold_size;
        let end = if fold_index < n_splits - 1 {
            start + fold_size
        } else {
            n_bars
        };
        let window = end - start;
        let split = (window as f64 * train_ratio) as i64;
        let test_candles = window - split;
        if split < MIN_TRAIN_CANDLES || test_candles < MIN_TEST_CANDLES {
            continue;
        }
        folds.push(Fold {
            fold: fold_index + 1,
            start,
            end,
            split,
            test_start: start + split,
            train_candles: split,
            test_candles,
        });
    }
    folds
}

/// Scores one fold's out-of-sample consistency (Python
/// `walk_forward.fold_robustness`), ported from TradingMCP: when both
/// windows lost money the test losing LESS scores above one
/// (`train / test`); a losing train with a non-losing test scores zero;
/// otherwise the test return over the train return, capped at two.
pub fn fold_robustness(train_return: f64, test_return: f64) -> f64 {
    if train_return == 0.0 {
        return if test_return == 0.0 { 1.0 } else { 0.0 };
    }
    if train_return < 0.0 && test_return < 0.0 {
        return py_round((train_return / test_return).clamp(0.0, 2.0), 2);
    }
    if train_return < 0.0 {
        return 0.0;
    }
    py_round((test_return / train_return).clamp(-1.0, 2.0), 2)
}

/// Names the robustness verdict band for an average score (Python
/// `walk_forward.verdict`).
pub fn verdict(avg_score: f64) -> &'static str {
    if avg_score >= 0.8 {
        "ROBUST -- strategy performs consistently in-sample and out-of-sample"
    } else if avg_score >= 0.5 {
        "MODERATE -- some degradation out-of-sample, use with caution"
    } else if avg_score >= 0.2 {
        "WEAK -- significant out-of-sample degradation, likely overfitted"
    } else {
        "OVERFITTED -- strategy fails out-of-sample, do not trade live"
    }
}

/// One window's aggregated trade metrics (Python
/// `walk_forward.aggregate_trades`' dicts).
#[derive(Clone, Copy, Debug)]
pub struct Aggregate {
    /// Total compounded return, percent.
    pub total_return_pct: f64,
    /// Trade count.
    pub total_trades: i64,
    /// Share of trades that closed green, percent.
    pub win_rate_pct: f64,
    /// Per-trade Sharpe, annualised.
    pub sharpe_ratio: f64,
    /// Max equity drawdown, percent (negative).
    pub max_drawdown_pct: f64,
}

/// Aggregates per-trade returns into the fold metrics (Python
/// `walk_forward.aggregate_trades`): compounds the trade returns into
/// a final capital exactly as TradingMCP's trade-only metric path does,
/// and derives the win rate, the close-to-close max drawdown and a
/// per-trade Sharpe from the same series.
pub fn aggregate_trades(returns: &[f64], initial_capital: f64, periods_per_year: i64) -> Aggregate {
    if returns.is_empty() {
        return Aggregate {
            total_return_pct: 0.0,
            total_trades: 0,
            win_rate_pct: 0.0,
            sharpe_ratio: 0.0,
            max_drawdown_pct: 0.0,
        };
    }
    let mut capital = initial_capital;
    let mut equity = Vec::with_capacity(returns.len());
    for value in returns {
        capital *= 1.0 + value / 100.0;
        equity.push(capital);
    }
    let total_return = (capital - initial_capital) / initial_capital * 100.0;
    let winners = returns.iter().filter(|value| **value > 0.0).count();
    let win_rate = winners as f64 / returns.len() as f64 * 100.0;
    let mut peak = initial_capital;
    let mut max_dd: f64 = 0.0;
    for value in &equity {
        peak = peak.max(*value);
        max_dd = max_dd.max((peak - *value) / peak * 100.0);
    }
    let fractions: Vec<f64> = returns.iter().map(|value| value / 100.0).collect();
    let mut sharpe = 0.0;
    if fractions.len() > 1 && periods_per_year > 0 {
        let mean = fractions.iter().sum::<f64>() / fractions.len() as f64;
        let variance = fractions
            .iter()
            .map(|value| (value - mean) * (value - mean))
            .sum::<f64>()
            / (fractions.len() - 1) as f64;
        let std = variance.sqrt();
        if std > 0.0 {
            sharpe = (mean - DEFAULT_RISK_FREE / periods_per_year as f64) / std;
            sharpe *= (periods_per_year as f64).sqrt();
        }
    }
    Aggregate {
        total_return_pct: py_round(total_return, 2),
        total_trades: returns.len() as i64,
        win_rate_pct: py_round(win_rate, 1),
        sharpe_ratio: py_round(sharpe, 2),
        max_drawdown_pct: py_round(-max_dd, 2),
    }
}

/// Converts a timeframe to its calendar bars per year (Python
/// `walk_forward.periods_per_year`): TradingMCP annualises the Sharpe
/// with trading-day counts (252 daily); this derives the count from
/// the bar length, which is display-only because the robustness score
/// uses returns, not the Sharpe.
pub fn periods_per_year(timeframe: Timeframe) -> i64 {
    let duration = crate::scripts::duration_ms(timeframe) as f64;
    if duration <= 0.0 {
        return 252;
    }
    py_round_i64(365.0 * 24.0 * 3600.0 * 1000.0 / duration, 0).max(1)
}

/// Rounds `value` to `decimals` places the way Python's `round(x, n)`
/// does: correctly rounded, halves to even.
pub fn py_round(value: f64, decimals: usize) -> f64 {
    format!("{value:.decimals$}").parse().unwrap_or(value)
}

/// Rounds `value` to a whole number the way Python's `round(x)` does.
fn py_round_i64(value: f64, _decimals: usize) -> i64 {
    format!("{value:.0}").parse().unwrap_or(value as i64)
}

/// TradingMCP-style capital and cost knobs of a validation (Python
/// `walk_forward.WalkForwardSettings`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalkForwardSettings {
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
    super::compare::DEFAULT_INITIAL_CAPITAL
}

/// Default commission.
fn default_commission() -> f64 {
    super::compare::DEFAULT_COMMISSION_PCT
}

/// Default slippage.
fn default_slippage() -> f64 {
    super::compare::DEFAULT_SLIPPAGE_PCT
}

/// One walk-forward validation of a single strategy (Python
/// `walk_forward.WalkForwardRequest`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalkForwardRequest {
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
    /// The strategy to validate.
    pub script_id: String,
    /// Fold count, two through ten.
    #[serde(default = "default_n_splits")]
    pub n_splits: i64,
    /// The train share of each fold, 0.5 through 0.9.
    #[serde(default = "default_train_ratio")]
    pub train_ratio: f64,
    /// Input overrides for the strategy.
    #[serde(default)]
    pub inputs: Map<String, Value>,
    /// Capital and cost knobs.
    #[serde(default = "default_settings")]
    pub settings: WalkForwardSettings,
}

/// Default fold count.
fn default_n_splits() -> i64 {
    DEFAULT_N_SPLITS
}

/// Default train share.
fn default_train_ratio() -> f64 {
    0.7
}

/// Default bars.
fn default_limit() -> u64 {
    5_000
}

/// Default capital and cost knobs.
fn default_settings() -> WalkForwardSettings {
    WalkForwardSettings {
        initial_capital: super::compare::DEFAULT_INITIAL_CAPITAL,
        commission_pct: super::compare::DEFAULT_COMMISSION_PCT,
        slippage_pct: super::compare::DEFAULT_SLIPPAGE_PCT,
    }
}

impl WalkForwardRequest {
    /// Applies the Python model's bounds.
    ///
    /// # Errors
    ///
    /// Returns the 422 `VALIDATION_FAILED` of the first broken field.
    pub fn check(&self) -> Result<Timeframe, V1Error> {
        use crate::scripts::models::{
            check_inputs_size, parse_tf, valid_instrument_id, valid_script_ref,
        };
        let mut fields: Vec<(String, &'static str)> = Vec::new();
        if !valid_instrument_id(&self.instrument_id) {
            fields.push(("body.instrument_id".into(), "String should match pattern"));
        }
        if !valid_script_ref(&self.script_id) {
            fields.push(("body.script_id".into(), "String should match pattern"));
        }
        if !(2..=5_000).contains(&self.limit) {
            fields.push(("body.limit".into(), "Input should be between 2 and 5000"));
        }
        if !(2..=MAX_N_SPLITS).contains(&self.n_splits) {
            fields.push(("body.n_splits".into(), "Input should be between 2 and 10"));
        }
        if !(MIN_TRAIN_RATIO..=MAX_TRAIN_RATIO).contains(&self.train_ratio) {
            if self.train_ratio < MIN_TRAIN_RATIO {
                fields.push((
                    "body.train_ratio".into(),
                    "Input should be greater than or equal to 0.5",
                ));
            } else {
                fields.push((
                    "body.train_ratio".into(),
                    "Input should be less than or equal to 0.9",
                ));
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
        if let Some((field, message)) = fields.first() {
            return Err(
                V1Error::validation("The request is invalid.").with_field(field.clone(), *message)
            );
        }
        check_inputs_size(&self.inputs)?;
        parse_tf(&self.timeframe, "body.timeframe")
    }
}

/// One fold's train and test windows and their robustness score
/// (Python `walk_forward.FoldResult`).
#[derive(Serialize)]
pub struct FoldResult {
    /// 1-based fold number.
    pub fold: i64,
    /// First train bar start, epoch ms.
    pub train_from_ms: i64,
    /// Last train bar start, epoch ms.
    pub train_to_ms: i64,
    /// Train window bar count.
    pub train_candles: i64,
    /// Train window total return, percent.
    pub train_return_pct: f64,
    /// Train window trade count.
    pub train_trades: i64,
    /// Train window per-trade Sharpe.
    pub train_sharpe: f64,
    /// First test bar start, epoch ms.
    pub test_from_ms: i64,
    /// Last test bar start, epoch ms.
    pub test_to_ms: i64,
    /// Test window bar count.
    pub test_candles: i64,
    /// Test window total return, percent.
    pub test_return_pct: f64,
    /// Test window trade count.
    pub test_trades: i64,
    /// Test window per-trade Sharpe.
    pub test_sharpe: f64,
    /// The score, null when insufficient data.
    pub fold_robustness_score: Option<f64>,
    /// True when the test window could not warm up.
    pub insufficient_data: bool,
}

/// A strategy's walk-forward validation (Python
/// `walk_forward.WalkForwardResponse`).
#[derive(Serialize)]
pub struct WalkForwardResponse {
    /// The validated instrument.
    pub instrument_id: String,
    /// The validated strategy.
    pub script_id: String,
    /// The bar resolution.
    pub timeframe: String,
    /// Bars of the full history.
    pub total_candles: i64,
    /// The fold count.
    pub n_splits: i64,
    /// The train share.
    pub train_ratio: f64,
    /// The history's first bar start, epoch ms.
    pub from_ms: i64,
    /// The history's last bar start, epoch ms.
    pub to_ms: i64,
    /// Mean train return over scored folds.
    pub avg_train_return_pct: f64,
    /// Mean test return over scored folds.
    pub avg_test_return_pct: f64,
    /// Mean fold robustness score.
    pub robustness_score: f64,
    /// Folds that were scored.
    pub scored_folds: i64,
    /// Folds excluded for lack of warmup.
    pub insufficient_data_folds: i64,
    /// The robustness verdict band.
    pub verdict: String,
    /// What the score measures.
    pub caveat: String,
    /// Out-of-sample trade count across folds.
    pub oos_total_trades: i64,
    /// Out-of-sample win rate.
    pub oos_win_rate_pct: f64,
    /// Out-of-sample per-trade Sharpe.
    pub oos_sharpe_ratio: f64,
    /// Out-of-sample max drawdown, percent.
    pub oos_max_drawdown_pct: f64,
    /// Out-of-sample compounded return, percent.
    pub oos_total_return_pct: f64,
    /// The period's buy-and-hold return.
    pub buy_and_hold_return_pct: f64,
    /// The starting cash.
    pub initial_capital: f64,
    /// The per-side commission, percent.
    pub commission_pct: f64,
    /// The per-side slippage, percent.
    pub slippage_pct: f64,
    /// The per-fold results.
    pub folds: Vec<FoldResult>,
}

/// Validates one strategy out-of-sample across walk-forward folds
/// (Python `WalkForwardService.walk_forward`).
///
/// # Errors
///
/// Returns 422 `VALIDATION_FAILED` on an out-of-range fold count,
/// train ratio, cost, an SMA200 strategy, or too little data; 422
/// `MISSING_DATA` when the range has no closed bars; and whatever the
/// run path answers when a slice cannot run.
pub async fn walk_forward(
    v1: &V1,
    principal: &Principal,
    request: &WalkForwardRequest,
) -> Result<Value, V1Error> {
    let short_id = request
        .script_id
        .strip_prefix("plugin:classic:")
        .unwrap_or(&request.script_id);
    if SMA200_STRATEGIES.contains(&short_id) {
        return Err(V1Error::validation(format!(
            "strategy '{}' requires SMA200 warmup (~{} bars) which exceeds typical walk-forward fold sizes; run it as a plain backtest instead",
            request.script_id,
            super::compare::SMA200_MIN_BARS
        )));
    }
    if let Some(err) = validate_costs(
        request.settings.initial_capital,
        request.settings.commission_pct,
        request.settings.slippage_pct,
    ) {
        return Err(V1Error::validation(err));
    }
    let tf = parse_tf(&request.timeframe, "body.timeframe")?;
    let scripts = host(v1)?;
    let base = ScriptRun {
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
        commission_bps: request.settings.commission_pct * 100.0,
        slippage_bps: request.settings.slippage_pct * 100.0,
        strategy_properties: None,
        currency_rates: None,
        benchmark_instrument: None,
        persist: false,
    };
    let batch = scripts.fetch(v1, &base, tf).await?;
    let bars = source_bars(&batch, &base);
    let bars = &bars.bars;
    let n_bars = bars.len() as i64;
    let minimum = 60_i64.max(request.n_splits * 20);
    if n_bars < minimum {
        return Err(V1Error::missing_data(format!(
            "not enough data ({n_bars} bars) for {} splits; try a longer period",
            request.n_splits
        )));
    }
    let warmup = warmup_bars(&request.script_id);
    let ann = periods_per_year(tf);
    let capital = request.settings.initial_capital;
    let folds = split_folds(n_bars, request.n_splits, request.train_ratio);
    if folds.is_empty() {
        return Err(V1Error::validation(
            "could not generate any valid folds; try a longer period or fewer splits",
        ));
    }
    let mut fold_results: Vec<(Fold, FoldResult)> = Vec::new();
    let mut all_test_returns: Vec<f64> = Vec::new();
    let mut insufficient_folds = 0_i64;
    for fold in folds {
        let train_returns = slice_returns(
            v1,
            principal,
            request,
            &base,
            bars,
            tf,
            fold.start,
            fold.test_start,
            warmup,
        )
        .await?;
        let test_returns = slice_returns(
            v1,
            principal,
            request,
            &base,
            bars,
            tf,
            fold.test_start,
            fold.end,
            warmup,
        )
        .await?;
        let insufficient = fold.test_start < warmup;
        let train_metrics = aggregate_trades(&train_returns, capital, ann);
        let test_metrics = aggregate_trades(&test_returns, capital, ann);
        all_test_returns.extend(test_returns);
        let score = if insufficient {
            insufficient_folds += 1;
            None
        } else {
            Some(fold_robustness(
                train_metrics.total_return_pct,
                test_metrics.total_return_pct,
            ))
        };
        fold_results.push((
            fold,
            fold_dict(&fold, bars, train_metrics, test_metrics, score),
        ));
    }
    let scored: Vec<&FoldResult> = fold_results
        .iter()
        .map(|(_, result)| result)
        .filter(|result| !result.insufficient_data)
        .collect();
    if scored.is_empty() {
        return Err(V1Error::validation(format!(
            "every test window starts with less than the ~{warmup} bars of history '{}' needs to warm up; use a longer period or fewer splits",
            request.script_id
        )));
    }
    let avg_train = mean(
        &scored
            .iter()
            .map(|result| result.train_return_pct)
            .collect::<Vec<_>>(),
    );
    let avg_test = mean(
        &scored
            .iter()
            .map(|result| result.test_return_pct)
            .collect::<Vec<_>>(),
    );
    let avg_robust = mean(
        &scored
            .iter()
            .filter_map(|result| result.fold_robustness_score)
            .collect::<Vec<_>>(),
    );
    let oos = aggregate_trades(&all_test_returns, capital, ann);
    let response = WalkForwardResponse {
        instrument_id: request.instrument_id.clone(),
        script_id: request.script_id.clone(),
        timeframe: request.timeframe.clone(),
        total_candles: n_bars,
        n_splits: request.n_splits,
        train_ratio: request.train_ratio,
        from_ms: bar_time(bars[0].as_object().expect("a bar object")),
        to_ms: bar_time(bars[bars.len() - 1].as_object().expect("a bar object")),
        avg_train_return_pct: py_round(avg_train, 2),
        avg_test_return_pct: py_round(avg_test, 2),
        robustness_score: py_round(avg_robust, 2),
        scored_folds: scored.len() as i64,
        insufficient_data_folds: insufficient_folds,
        verdict: verdict(avg_robust).to_owned(),
        caveat: CAVEAT.to_owned(),
        oos_total_trades: oos.total_trades,
        oos_win_rate_pct: oos.win_rate_pct,
        oos_sharpe_ratio: oos.sharpe_ratio,
        oos_max_drawdown_pct: oos.max_drawdown_pct,
        oos_total_return_pct: oos.total_return_pct,
        buy_and_hold_return_pct: buy_and_hold(
            bars,
            request.settings.commission_pct,
            request.settings.slippage_pct,
        ),
        initial_capital: capital,
        commission_pct: request.settings.commission_pct,
        slippage_pct: request.settings.slippage_pct,
        folds: fold_results.into_iter().map(|(_, result)| result).collect(),
    };
    serde_json::to_value(response).map_err(|err| {
        eprintln!("walk-forward response serialization failed: {err}");
        V1Error::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL",
            "An unexpected error occurred.",
            false,
        )
    })
}

/// Runs one slice with warmup and returns its trade returns (Python
/// `WalkForwardService._slice_returns`): the strategy runs on the
/// `warmup` bars before the slice on history the slice would already
/// have had, and only trades opened inside the slice count; a trade
/// still open at the slice's last bar is forced closed at that close.
#[allow(clippy::too_many_arguments)]
async fn slice_returns(
    v1: &V1,
    principal: &Principal,
    request: &WalkForwardRequest,
    base: &ScriptRun,
    bars: &[Value],
    tf: Timeframe,
    lo: i64,
    hi: i64,
    warmup: i64,
) -> Result<Vec<f64>, V1Error> {
    let scripts = host(v1)?;
    let warm_start = (lo - warmup).max(0) as usize;
    let run_request = ScriptRun {
        from_ms: Some(bar_time(bars[warm_start].as_object().expect("a bar object")) as u64),
        to_ms: if hi < bars.len() as i64 {
            Some(bar_time(bars[hi as usize].as_object().expect("a bar object")) as u64)
        } else {
            None
        },
        limit: 5_000,
        ..base.clone()
    };
    let result = scripts
        .run(
            v1,
            &principal.tenant_id,
            &request.script_id,
            &run_request,
            tf,
            None,
        )
        .await?;
    let slice_start = bar_time(bars[lo as usize].as_object().expect("a bar object"));
    let last_close = bars[(hi as usize).min(bars.len()) - 1]["close"]
        .as_f64()
        .unwrap_or_default();
    let mut returns = Vec::new();
    for trade in &result.trades {
        if trade.entry_time_ms < slice_start {
            continue;
        }
        if let Some(return_pct) = trade.return_pct {
            returns.push(return_pct);
        } else if trade.entry_price > 0.0 {
            returns.push((last_close - trade.entry_price) / trade.entry_price * 100.0);
        }
    }
    Ok(returns)
}

/// Builds one fold's result dict from its window metrics (Python
/// `walk_forward._fold_dict`).
fn fold_dict(
    fold: &Fold,
    bars: &[Value],
    train: Aggregate,
    test: Aggregate,
    score: Option<f64>,
) -> FoldResult {
    let start = fold.start as usize;
    let split = fold.split as usize;
    FoldResult {
        fold: fold.fold,
        train_from_ms: bar_time(bars[start].as_object().expect("a bar object")),
        train_to_ms: bar_time(bars[start + split - 1].as_object().expect("a bar object")),
        train_candles: fold.train_candles,
        train_return_pct: train.total_return_pct,
        train_trades: train.total_trades,
        train_sharpe: train.sharpe_ratio,
        test_from_ms: bar_time(bars[start + split].as_object().expect("a bar object")),
        test_to_ms: bar_time(
            bars[(fold.end - 1) as usize]
                .as_object()
                .expect("a bar object"),
        ),
        test_candles: fold.test_candles,
        test_return_pct: test.total_return_pct,
        test_trades: test.total_trades,
        test_sharpe: test.sharpe_ratio,
        fold_robustness_score: score,
        insufficient_data: score.is_none(),
    }
}

/// Computes the period's buy-and-hold return, net of one round trip
/// (Python `walk_forward._buy_and_hold`).
fn buy_and_hold(bars: &[Value], commission_pct: f64, slippage_pct: f64) -> f64 {
    if bars.len() < 2 {
        return 0.0;
    }
    let first = bars[0]["close"].as_f64().unwrap_or_default();
    let last = bars[bars.len() - 1]["close"].as_f64().unwrap_or_default();
    let gross = if first != 0.0 {
        (last - first) / first * 100.0
    } else {
        0.0
    };
    py_round(gross - (commission_pct + slippage_pct) * 2.0, 2)
}

/// Returns the arithmetic mean of `values` (Python
/// `statistics.fmean`).
fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

/// Returns a bar record's `time_ms`.
fn bar_time(bar: &Map<String, Value>) -> i64 {
    bar.get("time_ms")
        .and_then(Value::as_i64)
        .unwrap_or_default()
}
