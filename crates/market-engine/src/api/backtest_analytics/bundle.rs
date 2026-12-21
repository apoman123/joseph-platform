// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The metrics contract bundle models: the Python service's
//! `joseph/scripts/analytics.py` contract (`MetricsBundle` and its
//! sections) as the tearsheet endpoint's request body. Field declaration
//! order is the JSON field order of the Python service.

use serde::Deserialize;
use std::collections::BTreeMap;

/// One point of a chart series: `(time_ms, value)`.
pub type Point = (i64, f64);

/// The bundle's run header (Python `AnalyticsMeta`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyticsMeta {
    /// The instrument's canonical identifier.
    pub symbol: String,
    /// The script that ran.
    pub strategy_id: String,
    /// Bars the run evaluated.
    pub bars: i64,
    /// One bar's length in seconds.
    pub bar_seconds: i64,
    /// Bars per year the provider annualizes by.
    pub periods_per_year: i64,
    /// The benchmark, or None without one.
    pub benchmark_symbol: Option<String>,
    /// First bar's UTC date, `YYYY-MM-DD`; empty when unknown.
    pub start: String,
    /// Last bar's UTC date, `YYYY-MM-DD`; empty when unknown.
    pub end: String,
    /// The account currency code.
    pub currency: String,
}

/// One metrics grouping (Python `AnalyticsCategory`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyticsCategory {
    /// Stable category key.
    pub key: String,
    /// Display label.
    pub label: String,
    /// One-based display order.
    pub order: i64,
}

/// One scalar metric and how it renders (Python `AnalyticsMetric`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyticsMetric {
    /// The measurement; null when undefined or benchmark-gated.
    pub value: Option<f64>,
    /// Value formatting kind.
    pub fmt: String,
    /// The category key this metric belongs to.
    pub category: String,
    /// Direction flag, or None when descriptive.
    pub higher_better: Option<bool>,
    /// Display label.
    pub label: String,
    /// One-sentence explanation.
    pub description: String,
}

/// The bundle's chart series; points are `(time_ms, value)` (Python
/// `AnalyticsSeries`).
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyticsSeries {
    /// Strategy equity over the run.
    pub equity: Vec<Point>,
    /// The benchmark over the run; None without one.
    pub benchmark_equity: Option<Vec<Point>>,
    /// Equity drawdown as a negative fraction per point.
    pub drawdown: Vec<Point>,
    /// Calendar-month compounded returns, by month.
    pub monthly_returns: BTreeMap<String, f64>,
    /// Rolling-window Sharpe ratio, annualized.
    pub rolling_sharpe: Vec<Point>,
}

/// One run's metrics contract bundle, the frozen JSON contract (Python
/// `MetricsBundle`): the tearsheet endpoint's request body.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyticsBundle {
    /// The contract version; currently 1.
    pub schema_version: i64,
    /// The run header.
    pub meta: AnalyticsMeta,
    /// The category set, in display order.
    pub categories: Vec<AnalyticsCategory>,
    /// Every contract metric key, present even when null.
    pub metrics: BTreeMap<String, AnalyticsMetric>,
    /// The chart series.
    pub series: AnalyticsSeries,
}

impl AnalyticsBundle {
    /// Applies the Python model's bounds.
    ///
    /// # Errors
    ///
    /// Returns the 422 `VALIDATION_FAILED` of the first broken field.
    pub fn check(&self) -> Result<(), crate::api::error::V1Error> {
        let mut fields: Vec<(String, &'static str)> = Vec::new();
        if self.schema_version < 1 {
            fields.push((
                "body.schema_version".into(),
                "Input should be greater than or equal to 1",
            ));
        }
        if self.meta.bars < 0 {
            fields.push((
                "body.meta.bars".into(),
                "Input should be greater than or equal to 0",
            ));
        }
        if self.meta.bar_seconds <= 0 {
            fields.push((
                "body.meta.bar_seconds".into(),
                "Input should be greater than 0",
            ));
        }
        if self.meta.periods_per_year <= 0 {
            fields.push((
                "body.meta.periods_per_year".into(),
                "Input should be greater than 0",
            ));
        }
        for (index, category) in self.categories.iter().enumerate() {
            if category.order < 1 {
                fields.push((
                    format!("body.categories[{index}].order"),
                    "Input should be greater than or equal to 1",
                ));
            }
        }
        for (key, metric) in &self.metrics {
            if !matches!(
                metric.fmt.as_str(),
                "pct" | "ratio" | "days" | "currency" | "count"
            ) {
                fields.push((
                    format!("body.metrics.{key}.fmt"),
                    "Input should be 'pct', 'ratio', 'days', 'currency' or 'count'",
                ));
            }
        }
        if let Some((field, message)) = fields.first() {
            return Err(
                crate::api::error::V1Error::validation("The request is invalid.")
                    .with_field(field.clone(), *message),
            );
        }
        Ok(())
    }
}
