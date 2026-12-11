/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview What the Strategy Report can show: each strategy study on
 * the active chart (its latest run) and the Strategy panel's backtest.
 * Also holds the runtime-local mark style of the panel's backtest, which
 * the chart's execution-mark layer reads.
 */

import type {
  ChartState,
  ScriptResult,
  StrategyMarksStyle,
  StrategyReportOutput,
  StudyStrategySettings,
} from '@joseph/contracts';
import {createStore, type WritableStore} from '@joseph/feature-registry';
import {DEFAULT_MARKS} from './strategy-properties';
import {strategyReportOf} from './report-model';

/** One strategy run the report can show. */
export interface ReportSource {
  /** Stable id: `study:<chart>:<study>` or `panel`. */
  id: string;
  /** Name shown in the picker. */
  label: string;
  /** A chart study, or the Strategy panel's backtest. */
  origin: 'study' | 'panel';
  /** Chart of a study source. */
  chartId: string | null;
  /** Study id of a study source. */
  studyId: string | null;
  /** Latest result, or null before the first run. */
  result: ScriptResult | null;
  /** The validated report of `result`, or null. */
  output: StrategyReportOutput | null;
  /** A study's saved Strategy Properties and marks. */
  settings: StudyStrategySettings | undefined;
}

/**
 * Lists the report sources: the visible strategy studies of a chart, then
 * the Strategy panel's last backtest.
 * @param chart Active chart.
 * @param results Latest study results by `<chart id>:<study id>`.
 * @param panel The Strategy panel's last backtest and its title, or null.
 * @return Sources in picker order.
 */
export function reportSources(
  chart: ChartState | undefined,
  results: Readonly<Record<string, ScriptResult>>,
  panel: {result: ScriptResult; title: string} | null
): ReportSource[] {
  const sources: ReportSource[] = [];
  for (const study of chart?.studies ?? []) {
    if (study.kind !== 'strategy' || !chart) continue;
    const raw = results[`${chart.chart_id}:${study.study_id}`] ?? null;
    // A result of another symbol or timeframe is stale until the rerun.
    const result =
      raw &&
      raw.instrument_id === chart.instrument_id &&
      raw.tf === chart.timeframe
        ? raw
        : null;
    sources.push({
      id: `study:${chart.chart_id}:${study.study_id}`,
      label: study.name,
      origin: 'study',
      chartId: chart.chart_id,
      studyId: study.study_id,
      result,
      output: strategyReportOf(result),
      settings: study.strategy,
    });
  }
  if (panel) {
    sources.push({
      id: 'panel',
      label: `${panel.title} (Strategy panel backtest)`,
      origin: 'panel',
      chartId: null,
      studyId: null,
      result: panel.result,
      output: strategyReportOf(panel.result),
      settings: undefined,
    });
  }
  return sources;
}

/** Runtime-local state shared by the report panel and the chart. */
export interface StrategyViewState {
  /** Mark style of the Strategy panel's backtest when shown on charts. */
  panelMarks: WritableStore<StrategyMarksStyle>;
}

/** View state per runtime key (one per terminal runtime). */
const views = new WeakMap<object, StrategyViewState>();

/**
 * Returns the strategy view state of a terminal runtime.
 * @param key The terminal runtime (any stable object).
 * @return Stores created on first use.
 */
export function strategyView(key: object): StrategyViewState {
  let view = views.get(key);
  if (!view) {
    view = {panelMarks: createStore<StrategyMarksStyle>(DEFAULT_MARKS)};
    views.set(key, view);
  }
  return view;
}
