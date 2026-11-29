/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Slow study refreshes, selection changes and drawing failures. */

import {FakeChartPort} from '@joseph/chart-core';
import type {ScriptBatchResult, ScriptResult} from '@joseph/contracts';
import {activeChart} from '@joseph/terminal-shell';
import {act, renderHook} from '@testing-library/react';
import {afterEach, describe, expect, it, vi} from 'vitest';
import {createRuntime} from '../composition/runtime';
import {studyKey, useStudyRuns} from './python-studies';
import {pythonState} from './python-state';

/** Synthetic clients keep scheduler tests independent of Docker and networks. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/** Complete overlay result for checking whether a completed run gets drawn. */
const RESULT: ScriptResult = {
  script_id: 'builtin:ema',
  source_hash: 'scheduler-test',
  version: 0,
  kind: 'indicator',
  instrument_id: 'mock:perp:BTCUSD',
  tf: '1m',
  bars_count: 1,
  feed_state: 'DEMO',
  data_source: 'mock',
  complete: true,
  overlay: true,
  plots: [],
  fills: [],
  equity_curve: [],
  metrics: {},
};

/** One successful response whose completion tests control explicitly. */
const ANSWER: ScriptBatchResult = {
  results: [{script_id: RESULT.script_id, result: RESULT}],
};

afterEach(() => {
  vi.useRealTimers();
  localStorage.clear();
});

describe('study run scheduling', () => {
  it('draws slow results before scheduling another live refresh', async () => {
    vi.useFakeTimers();
    const runtime = createRuntime(() => [], DEMO);
    const port = new FakeChartPort();
    const chart = activeChart(runtime.workspace.get());
    let finish: (answer: ScriptBatchResult) => void = () => undefined;
    const request = vi
      .spyOn(runtime.clients.studies, 'runBatch')
      .mockReturnValue(
        new Promise(resolve => {
          finish = resolve;
        })
      );
    const view = renderHook(() => useStudyRuns(port, chart, runtime, 60_000));
    await act(async () => void (await vi.advanceTimersByTimeAsync(15_000)));
    expect(request).toHaveBeenCalledTimes(1);
    expect(port.canvasLayers.size).toBe(0);
    await act(async () => void finish(ANSWER));
    expect(port.canvasLayers.has(`study:${chart.chart_id}:builtin:ema`)).toBe(
      true
    );
    await act(async () => void (await vi.advanceTimersByTimeAsync(4999)));
    expect(request).toHaveBeenCalledTimes(1);
    await act(async () => void (await vi.advanceTimersByTimeAsync(1)));
    expect(request).toHaveBeenCalledTimes(2);
    view.unmount();
  });

  it('coalesces selection changes while an older run is still pending', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const port = new FakeChartPort();
    const chart = activeChart(runtime.workspace.get());
    let finish: (answer: ScriptBatchResult) => void = () => undefined;
    const request = vi
      .spyOn(runtime.clients.studies, 'runBatch')
      .mockReturnValueOnce(new Promise(resolve => void (finish = resolve)))
      .mockResolvedValue(ANSWER);
    const view = renderHook(
      ({selected}) => useStudyRuns(port, selected, runtime, 60_000),
      {initialProps: {selected: chart}}
    );
    await act(async () => undefined);
    view.rerender({selected: {...chart, studies: chart.studies.slice(0, 2)}});
    view.rerender({selected: {...chart, studies: chart.studies.slice(0, 1)}});
    await act(async () => undefined);
    expect(request).toHaveBeenCalledTimes(1);
    await act(async () => void finish(ANSWER));
    expect(request).toHaveBeenCalledTimes(2);
    expect(request.mock.calls[1]?.[0].runs).toHaveLength(1);
    view.unmount();
  });

  it('keeps a drawing failure from marking the rest of the batch failed', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const port = new FakeChartPort();
    const chart = activeChart(runtime.workspace.get());
    vi.spyOn(runtime.clients.studies, 'runBatch').mockResolvedValue({
      results: chart.studies.map(study => ({
        script_id: study.script_id,
        result: RESULT,
      })),
    });
    vi.spyOn(port, 'addCanvasLayer').mockImplementationOnce(() => {
      throw new Error('invalid drawing');
    });
    const view = renderHook(() => useStudyRuns(port, chart, runtime, 60_000));
    await act(async () => undefined);
    const failed = chart.studies[0];
    if (!failed) throw new Error('expected an initial study');
    expect(view.result.current).toEqual({[failed.study_id]: 'invalid drawing'});
    const drawn = chart.studies.at(-1);
    if (!drawn) throw new Error('expected another study');
    expect(
      port.canvasLayers.has(`study:${chart.chart_id}:${drawn.study_id}`)
    ).toBe(true);
    expect(
      pythonState(runtime).results.get()[
        studyKey(chart.chart_id, drawn.study_id)
      ]
    ).toBe(RESULT);
    view.unmount();
  });
  it('draws streamed results before the rest of the batch finishes', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const port = new FakeChartPort();
    const chart = activeChart(runtime.workspace.get());
    let finish: (answer: ScriptBatchResult) => void = () => undefined;
    const draw = vi.spyOn(port, 'addCanvasLayer');
    vi.spyOn(runtime.clients.studies, 'runBatch').mockImplementation(
      (_body, onResult) => {
        const first = ANSWER.results[0];
        if (first) onResult?.(first, 0);
        return new Promise(resolve => void (finish = resolve));
      }
    );
    const view = renderHook(() => useStudyRuns(port, chart, runtime, 60_000));
    await act(async () => undefined);
    expect(port.canvasLayers.has(`study:${chart.chart_id}:builtin:ema`)).toBe(
      true
    );
    expect(draw).toHaveBeenCalledTimes(1);
    await act(async () => void finish(ANSWER));
    expect(draw).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it('keeps completed drawings when a later stream record fails', async () => {
    const runtime = createRuntime(() => [], DEMO);
    const port = new FakeChartPort();
    const chart = activeChart(runtime.workspace.get());
    vi.spyOn(runtime.clients.studies, 'runBatch').mockImplementation(
      (_body, onResult) => {
        const first = ANSWER.results[0];
        if (first) onResult?.(first, 0);
        return Promise.reject(new Error('stream disconnected'));
      }
    );
    const view = renderHook(() => useStudyRuns(port, chart, runtime, 60_000));
    await act(async () => undefined);
    expect(view.result.current['builtin:ema']).toBeUndefined();
    expect(view.result.current['builtin:volume_delta']).toBe(
      'stream disconnected'
    );
    expect(port.canvasLayers.has(`study:${chart.chart_id}:builtin:ema`)).toBe(
      true
    );
    view.unmount();
  });
});
