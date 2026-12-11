/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Draws strategies' execution marks on a chart: the fills of
 * each visible strategy study's Strategy Report, in the study's mark
 * style, and those of the Strategy panel's backtest while it is shown on
 * charts of its instrument and timeframe. Each strategy gets its own
 * canvas layer above the script plots, which the Python and Pine painter
 * draws separately.
 */

'use client';
import type {ChartPort} from '@joseph/chart-core';
import type {ChartState} from '@joseph/contracts';
import {shownOnInterval} from '@joseph/terminal-shell';
import {useEffect} from 'react';
import type {TerminalRuntime} from '../composition/runtime';
import {buildMarks, marksLayer} from '../features/strategy/execution-marks';
import {strategyReportOf} from '../features/strategy/report-model';
import {strategyView} from '../features/strategy/report-sources';
import {DEFAULT_MARKS} from '../features/strategy/strategy-properties';
import {pythonState} from './python-state';
import {useStore} from './react-bindings';

/**
 * Adds the execution-mark layers of a chart's strategies.
 * @param port Mounted chart renderer, or null before mount.
 * @param chart Chart state (instrument, timeframe and studies).
 * @param runtime Terminal runtime holding the results.
 * @param atMs Replay cursor (later fills are hidden), or null when live.
 */
export function useExecutionMarks(
  port: ChartPort | null,
  chart: ChartState,
  runtime: TerminalRuntime,
  atMs: number | null
): void {
  const state = pythonState(runtime);
  const results = useStore(state.results);
  const preview = useStore(state.strategyPreview);
  const panelMarks = useStore(strategyView(runtime).panelMarks);
  const {chart_id: chartId, instrument_id: instrumentId, timeframe} = chart;
  const studies = chart.studies;
  // Chart settings → Events → Strategy executions.
  const shownMarks = chart.settings?.events?.executions !== false;
  useEffect(() => {
    if (!port || !shownMarks) return;
    const disposers: Array<() => void> = [];
    const matches = (result: {instrument_id: string; tf: string}) =>
      result.instrument_id === instrumentId && result.tf === timeframe;
    for (const study of studies) {
      if (study.kind !== 'strategy' || !study.visible) continue;
      if (!shownOnInterval(study.style, timeframe)) continue;
      const result = results[`${chartId}:${study.study_id}`];
      const output =
        result && matches(result) ? strategyReportOf(result) : null;
      if (!output) continue;
      disposers.push(
        port.addCanvasLayer(
          marksLayer(
            `marks:${chartId}:${study.study_id}`,
            buildMarks(output.fills, atMs),
            study.strategy?.marks ?? DEFAULT_MARKS
          )
        )
      );
    }
    const shown =
      preview && matches(preview) ? strategyReportOf(preview) : null;
    if (shown) {
      disposers.push(
        port.addCanvasLayer(
          marksLayer(
            `marks:${chartId}:panel`,
            buildMarks(shown.fills, atMs),
            panelMarks
          )
        )
      );
    }
    port.invalidate();
    return () => {
      for (const dispose of disposers) {
        dispose();
      }
      port.invalidate();
    };
  }, [
    port,
    shownMarks,
    chartId,
    instrumentId,
    timeframe,
    studies,
    results,
    preview,
    panelMarks,
    atMs,
  ]);
}
