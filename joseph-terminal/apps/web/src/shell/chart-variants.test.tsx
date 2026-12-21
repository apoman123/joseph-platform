/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Integration tests for the render-variant chart styles: the
 * style menu lists all six, the choice persists across a reload, and the
 * feed seam passes the raw bars through for every one of them (jsdom; the
 * chart library is replaced by `FakeChartPort`).
 */

import {FakeChartPort} from '@joseph/chart-core';
import {
  type Candle,
  type CandleBatch,
  type ChartType,
  type Timeframe,
} from '@joseph/contracts';
import {activeChart} from '@joseph/terminal-shell';
import {act, fireEvent, render, screen, waitFor} from '@testing-library/react';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime, type TerminalRuntime} from '../composition/runtime';
import {toChartBar} from './chart-bars';
import {ChartPane} from './chart-pane';
import {useStore} from './react-bindings';
import {RuntimeProvider} from './runtime-context';
import {TopBar} from './top-bar';

vi.mock('@joseph/chart-core/lwc', async () => {
  const core = await import('@joseph/chart-core');
  return {createLwcChartPort: () => new core.FakeChartPort()};
});

/** DEMO configuration. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/** First fixture bar start; keeps stamps away from zero. */
const BASE_MS = 1_700_000_000_000;

/** The render-variant styles of this batch, in menu order. */
const NEW_TYPES: readonly ChartType[] = [
  'hollow_candles',
  'line_markers',
  'step_line',
  'baseline',
  'columns',
  'high_low',
];

/**
 * Builds a deterministic fixture batch: 30 bars, the first flat at 100 and
 * each later bar opening at the previous close and closing one higher.
 * @param instrumentId Chart instrument.
 * @param timeframe Chart timeframe.
 * @return Candle batch.
 */
function fixtureBatch(instrumentId: string, timeframe: Timeframe): CandleBatch {
  const candles: Candle[] = [];
  for (let index = 0; index < 30; index += 1) {
    const open = index === 0 ? 100 : 99 + index;
    const close = 100 + index;
    candles.push({
      instrument_id: instrumentId,
      timeframe,
      start_ms: BASE_MS + index * 60_000,
      end_ms: BASE_MS + (index + 1) * 60_000,
      open: String(open),
      high: String(Math.max(open, close)),
      low: String(Math.min(open, close)),
      close: String(close),
      base_volume: '1',
      is_final: true,
      revision: 0,
      source: 'mock',
      feed_state: 'DEMO',
      received_at_ms: BASE_MS + (index + 1) * 60_000,
    });
  }
  return {
    schema_version: 1,
    instrument_id: instrumentId,
    timeframe,
    candles,
    feed_state: 'DEMO',
    source: 'mock',
    as_of_ms: BASE_MS + 30 * 60_000,
    complete: true,
    gaps: [],
  };
}

/**
 * Renders the active chart pane, sourcing the chart from the workspace store
 * exactly like the chart grid does, so a dispatched chart type reaches the
 * pane through `chartRef`.
 * @param props Runtime.
 * @return Pane element.
 */
function PaneHost({runtime}: {runtime: TerminalRuntime}) {
  const workspace = useStore(runtime.workspace);
  const chart = activeChart(workspace);
  return (
    <ChartPane
      chart={chart}
      active
      runtime={runtime}
      onMenu={() => undefined}
    />
  );
}

/**
 * Creates an activated DEMO runtime whose candle history is a deterministic
 * fixture.
 * @return Runtime plus the fixture batch.
 */
async function paneRuntime(): Promise<{
  runtime: TerminalRuntime;
  batch: CandleBatch;
}> {
  const runtime = createRuntime(composeFeatures, DEMO);
  await runtime.registry.activateAll();
  const chart = activeChart(runtime.workspace.get());
  const batch = fixtureBatch(chart.instrument_id, chart.timeframe);
  vi.spyOn(runtime.clients.market, 'getCandles').mockResolvedValue(batch);
  return {runtime, batch};
}

/**
 * Waits until the pane's fake chart exists.
 * @param runtime Runtime.
 * @param chartId Chart id.
 * @return Fake chart port.
 */
async function fakePort(runtime: TerminalRuntime, chartId: string) {
  await waitFor(
    () => void expect(runtime.charts.get(chartId)).toBeInstanceOf(FakeChartPort)
  );
  const port = runtime.charts.get(chartId);
  if (!(port instanceof FakeChartPort)) throw new Error('no fake chart');
  return port;
}

beforeEach(() => void localStorage.clear());

describe('render-variant style menu', () => {
  it('lists every new style and persists the choice across a reload', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    render(
      <RuntimeProvider runtime={runtime}>
        <TopBar />
      </RuntimeProvider>
    );
    const select = screen.getByLabelText('Chart style');
    const values = Array.from(select.querySelectorAll('option')).map(
      option => option.value
    );
    for (const value of NEW_TYPES) {
      expect(values).toContain(value);
    }

    fireEvent.change(select, {target: {value: 'high_low'}});
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    await waitFor(
      () =>
        void expect(activeChart(runtime.workspace.get()).chart_type).toBe(
          'high_low'
        )
    );
    runtime.flush();

    // The choice survives a reload through the stored workspace.
    const reloaded = createRuntime(() => [], DEMO);
    expect(activeChart(reloaded.workspace.get()).chart_type).toBe('high_low');
    expect(activeChart(reloaded.workspace.get()).chart_id).toBe(chartId);
  });
});

describe('render-variant feed seam', () => {
  it('passes the raw bars through for every new style', async () => {
    const {runtime, batch} = await paneRuntime();
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    render(
      <RuntimeProvider runtime={runtime}>
        <PaneHost runtime={runtime} />
      </RuntimeProvider>
    );
    const port = await fakePort(runtime, chartId);
    await waitFor(() => void expect(port.bars).toHaveLength(30));
    const raw = batch.candles.map(toChartBar);

    for (const chartType of NEW_TYPES) {
      act(() => {
        runtime.dispatch({type: 'setChartType', chartId, chartType});
      });
      await waitFor(() => void expect(port.config?.chartType).toBe(chartType));
      // Render variants draw the raw bars; no transform sits in the seam.
      expect(port.bars).toEqual(raw);
    }
    runtime.flush();
  });
});
