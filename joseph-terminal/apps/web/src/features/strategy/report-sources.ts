/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview What the Strategy Report can show: each strategy study on
 * the active chart (its latest run), the Strategy panel's backtest and a
 * stored history run. Also holds the runtime-local mark style of the
 * panel's backtest, which the chart's execution-mark layer reads.
 */

import {
  isStrategyReport,
  type BacktestRun,
  type ChartState,
  type ScriptResult,
  type StrategyMarksStyle,
  type StrategyReportOutput,
  type StudyStrategySettings,
} from '@joseph/contracts';
import {createStore, type WritableStore} from '@joseph/feature-registry';
import {translate} from '@joseph/i18n';
import {DEFAULT_MARKS} from './strategy-properties';
import {strategyReportOf} from './report-model';

/** One strategy run the report can show. */
export interface ReportSource {
  /** Stable id: `study:<chart>:<study>`, `panel` or `saved:<run_id>`. */
  id: string;
  /** Name shown in the picker. */
  label: string;
  /** A chart study, the Strategy panel's backtest or a stored run. */
  origin: 'study' | 'panel' | 'saved';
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
  /** The stored run behind a `saved` source, or null. */
  saved: BacktestRun | null;
}

/**
 * Rebuilds a read-only run result from a stored history run: the report
 * and its equity, the Summary as metrics and the run's shape. The result
 * feeds the report panel's display only; nothing re-runs from it.
 * @param run Stored run.
 * @return The reconstructed result.
 */
export function savedResult(run: BacktestRun): ScriptResult {
  const output = isStrategyReport(run.report) ? run.report : null;
  const equity = output?.report.equity ?? [];
  return {
    script_id: run.script_id,
    version: run.version,
    kind: 'strategy',
    source_hash: '',
    instrument_id: run.instrument_id,
    tf: run.timeframe,
    bars_count: equity.length,
    feed_state: 'HISTORY',
    data_source: 'history',
    complete: true,
    overlay: false,
    plots: [],
    fills: [],
    equity_curve: equity.map(point => ({
      time_ms: point.time_ms,
      value: point.equity,
    })),
    metrics: run.summary,
    strategy: run.report,
    run_id: run.run_id,
  };
}

/**
 * Lists the report sources: the visible strategy studies of a chart, then
 * the Strategy panel's last backtest and, when one is open, the stored
 * history run.
 * @param chart Active chart.
 * @param results Latest study results by `<chart id>:<study id>`.
 * @param panel The Strategy panel's last backtest and its title, or null.
 * @param saved The stored run opened from the history and its title, or
 *     null.
 * @return Sources in picker order.
 */
export function reportSources(
  chart: ChartState | undefined,
  results: Readonly<Record<string, ScriptResult>>,
  panel: {result: ScriptResult; title: string} | null,
  saved: {run: BacktestRun; title: string} | null = null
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
      saved: null,
    });
  }
  if (panel) {
    sources.push({
      id: 'panel',
      // The suffix is picker chrome; the title itself is data.
      label: translate(
        '{{title}} (Strategy panel backtest)',
        'features-other',
        {
          title: panel.title,
        }
      ),
      origin: 'panel',
      chartId: null,
      studyId: null,
      result: panel.result,
      output: strategyReportOf(panel.result),
      settings: undefined,
      saved: null,
    });
  }
  if (saved) {
    const day = new Date(saved.run.created_at_ms).toISOString().slice(0, 10);
    sources.push({
      id: `saved:${saved.run.run_id}`,
      // The suffix is picker chrome; the title and the date are data.
      label: translate('{{title}} (history {{day}})', 'features-other', {
        title: saved.title,
        day,
      }),
      origin: 'saved',
      chartId: null,
      studyId: null,
      result: savedResult(saved.run),
      output: isStrategyReport(saved.run.report) ? saved.run.report : null,
      settings: undefined,
      saved: saved.run,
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
