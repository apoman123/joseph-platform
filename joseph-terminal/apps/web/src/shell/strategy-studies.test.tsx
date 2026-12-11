/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Strategy studies on a chart: runs carry each study's
 * Strategy Properties and range (one batch per set of properties), and the
 * execution-mark layer follows the studies' results and the Strategy
 * panel's preview.
 */

import {FakeChartPort} from '@joseph/chart-core';
import type {ChartState, ScriptBatchRun, ScriptResult} from '@joseph/contracts';
import {
  DEMO_SAMPLE_STRATEGY_ID,
  demoStrategyCandles,
  runDemoSample,
} from '@joseph/mock-provider';
import {activeChart, defaultStudyStyle} from '@joseph/terminal-shell';
import {act, renderHook} from '@testing-library/react';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {createRuntime} from '../composition/runtime';
import {DEFAULT_SETTINGS} from '../features/strategy/strategy-properties';
import {useExecutionMarks} from './execution-marks-layer';
import {studyKey, useStudyRuns} from './python-studies';
import {pythonState} from './python-state';

/** DEMO configuration without servers. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

afterEach(() => {
  localStorage.clear();
});

/**
 * Returns a chart holding the sample strategy twice, with different
 * properties, and one indicator.
 * @param chart Base chart.
 * @return Chart state.
 */
function withStrategies(chart: ChartState): ChartState {
  const study = (studyId: string, capital: number | null) => ({
    study_id: studyId,
    script_id: DEMO_SAMPLE_STRATEGY_ID,
    version: 0,
    kind: 'strategy' as const,
    name: 'SMA Cross',
    visible: true,
    inputs: {},
    colors: {},
    style: defaultStudyStyle(),
    ...(capital === null
      ? {}
      : {
          strategy: {
            ...DEFAULT_SETTINGS,
            properties: {initial_capital: capital},
            from_ms: 1000,
          },
        }),
  });
  return {
    ...chart,
    instrument_id: 'mock:perp:BTCUSD',
    timeframe: '1h',
    studies: [
      ...chart.studies.slice(0, 1),
      study(DEMO_SAMPLE_STRATEGY_ID, null),
      study(`${DEMO_SAMPLE_STRATEGY_ID}#2`, 5000),
    ],
  };
}

/**
 * Runs the DEMO sample for a chart.
 * @param chart Chart.
 * @return Result with a Strategy Report.
 */
function sampleResult(chart: ChartState): ScriptResult {
  return runDemoSample({
    instrumentId: chart.instrument_id,
    tf: chart.timeframe,
    candles: demoStrategyCandles(
      {instrument_id: chart.instrument_id, tf: chart.timeframe, limit: 300},
      1_790_000_000_000
    ),
    inputs: {},
    properties: null,
    mintick: 0.1,
  });
}

describe('strategy study runs', () => {
  it('batches strategies by their properties and sends them', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const port = new FakeChartPort();
    const chart = withStrategies(activeChart(runtime.workspace.get()));
    const bodies: ScriptBatchRun[] = [];
    vi.spyOn(runtime.clients.studies, 'runBatch').mockImplementation(
      async body => {
        bodies.push(body);
        return {results: []};
      }
    );
    const view = renderHook(() => useStudyRuns(port, chart, runtime, 60_000));
    await act(async () => undefined);
    const strategies = bodies.filter(body => !body.include_open);
    expect(strategies).toHaveLength(2);
    const plain = strategies.find(body => !body.strategy_properties);
    const changed = strategies.find(body => body.strategy_properties);
    expect(plain?.runs.map(run => run.script_id)).toEqual([
      DEMO_SAMPLE_STRATEGY_ID,
    ]);
    expect(plain?.from_ms).toBeUndefined();
    expect(changed).toMatchObject({
      strategy_properties: {initial_capital: 5000},
      from_ms: 1000,
    });
    view.unmount();
  });
});

describe('execution marks layer', () => {
  it('draws the marks of visible strategy studies and the preview', () => {
    const runtime = createRuntime(() => [], DEMO);
    const port = new FakeChartPort();
    const chart = withStrategies(activeChart(runtime.workspace.get()));
    const state = pythonState(runtime);
    const result = sampleResult(chart);
    state.results.set({
      [studyKey(chart.chart_id, DEMO_SAMPLE_STRATEGY_ID)]: result,
    });
    const view = renderHook(
      ({shown}) => void useExecutionMarks(port, shown, runtime, null),
      {initialProps: {shown: chart}}
    );
    const key = `marks:${chart.chart_id}:${DEMO_SAMPLE_STRATEGY_ID}`;
    expect(port.canvasLayers.has(key)).toBe(true);
    // The second study has no result yet, so it draws nothing.
    expect(port.canvasLayers.size).toBe(1);
    view.rerender({
      shown: {
        ...chart,
        studies: chart.studies.map(study => ({...study, visible: false})),
      },
    });
    expect(port.canvasLayers.has(key)).toBe(false);
    act(() => void state.strategyPreview.set(result));
    expect(port.canvasLayers.has(`marks:${chart.chart_id}:panel`)).toBe(true);
    // A result of another timeframe is stale and not drawn.
    view.rerender({shown: {...chart, timeframe: '4h'}});
    expect(port.canvasLayers.size).toBe(0);
    view.unmount();
  });
});
