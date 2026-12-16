/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Backtest analytics feature entry: the metrics panel and
 * its public building blocks (contract, source seam, visibility state and
 * charts) for the bottom dock of the terminal.
 */

export {backtestAnalyticsFeature} from './backtest-analytics-feature';
export {AnalyticsPanel, type AnalyticsPanelProps} from './analytics-panel';
export {
  parseAnalyticsBundle,
  type AnalyticsBundle,
  type AnalyticsCategory,
  type AnalyticsMeta,
  type AnalyticsMetric,
  type AnalyticsSeries,
  type MetricFormat,
  type SeriesPoint,
} from './contract';
export {
  createEngineAnalyticsSource,
  createMockAnalyticsSource,
  AnalyticsContractError,
  type AnalyticsRequest,
  type AnalyticsSource,
  type EngineAnalyticsConfig,
} from './data-source';
export {
  DEFAULT_VISIBLE_METRICS,
  createVisibilityController,
  type VisibilityController,
  type VisibilitySettings,
} from './visibility';
