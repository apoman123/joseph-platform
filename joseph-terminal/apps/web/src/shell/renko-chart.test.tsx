/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Integration tests for the Renko chart type: the style
 * selector and brick size field, the brick transform feeding the chart port
 * through the existing feed seam, streamed re-feeds, the raw series cache and
 * persistence across a reload. The chart library is replaced by
 * `FakeChartPort` (jsdom).
 */

import {FakeChartPort} from '@joseph/chart-core';
import {
  type Candle,
  type CandleBatch,
  type StreamEnvelope,
  type StreamHandler,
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
import {toRenkoBricks} from './renko';
import {RuntimeProvider} from './runtime-context';
import {seriesCache, seriesKey} from './series-cache';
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
 * exactly like the chart grid does, so a dispatched chart type or brick size
 * reaches the pane through `chartRef`.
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

/** Helpers returned by {@link paneRuntime}. */
interface PaneRuntime {
  /** Runtime under test. */
  runtime: TerminalRuntime;
  /** Active chart id. */
  chartId: string;
  /** Deterministic fixture batch the pane loads. */
  batch: CandleBatch;
  /** Delivers one envelope to the pane's candles subscription. */
  deliver: (envelope: StreamEnvelope) => void;
}

/**
 * Creates an activated DEMO runtime whose candle history and stream are
 * deterministic fixtures. The stream subscription is captured so a test can
 * deliver `candle.updated` envelopes the way the live socket would.
 * @return Runtime plus delivery helpers.
 */
async function paneRuntime(): Promise<PaneRuntime> {
  const runtime = createRuntime(composeFeatures, DEMO);
  await runtime.registry.activateAll();
  const chart = activeChart(runtime.workspace.get());
  const batch = fixtureBatch(chart.instrument_id, chart.timeframe);
  vi.spyOn(runtime.clients.market, 'getCandles').mockResolvedValue(batch);
  let receive: StreamHandler = () => undefined;
  vi.spyOn(runtime.clients.marketStream, 'subscribe').mockImplementation(
    (channels, handler) => {
      if (channels.some(channel => channel.channel === 'candles')) {
        receive = handler;
      }
      return () => undefined;
    }
  );
  return {
    runtime,
    chartId: chart.chart_id,
    batch,
    deliver: envelope => {
      receive(envelope);
    },
  };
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

/**
 * Switches the chart to Renko with a fixed brick size.
 * @param runtime Runtime.
 * @param chartId Chart id.
 * @param brickSize Box size in price units.
 */
function selectRenko(
  runtime: TerminalRuntime,
  chartId: string,
  brickSize: number
): void {
  act(() => {
    runtime.dispatch({
      type: 'patchChartSettings',
      chartId,
      patch: {renko: {brick_size: brickSize}},
    });
    runtime.dispatch({type: 'setChartType', chartId, chartType: 'renko'});
  });
}

beforeEach(() => void localStorage.clear());

describe('Renko style selector', () => {
  it('selects Renko, edits the brick size and hides the field elsewhere', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    render(
      <RuntimeProvider runtime={runtime}>
        <TopBar />
      </RuntimeProvider>
    );
    const select = screen.getByLabelText('Chart style');
    expect(
      Array.from(select.querySelectorAll('option')).map(option => option.value)
    ).toContain('renko');
    expect(screen.queryByTestId('renko-brick-size')).toBeNull();

    fireEvent.change(select, {target: {value: 'renko'}});
    await waitFor(
      () =>
        void expect(activeChart(runtime.workspace.get()).chart_type).toBe(
          'renko'
        )
    );

    const field = screen.getByTestId('renko-brick-size');
    expect(field).toHaveAttribute('placeholder', 'auto');
    fireEvent.change(field, {target: {value: '2.5'}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.renko?.brick_size
        ).toBe(2.5)
    );
    fireEvent.change(field, {target: {value: ''}});
    await waitFor(
      () =>
        void expect(
          activeChart(runtime.workspace.get()).settings?.renko?.brick_size
        ).toBeNull()
    );

    fireEvent.change(select, {target: {value: 'candles'}});
    await waitFor(
      () => void expect(screen.queryByTestId('renko-brick-size')).toBeNull()
    );
    runtime.flush();
  });

  it('restores the chart type and brick size after a reload', () => {
    const runtime = createRuntime(() => [], DEMO);
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    act(() => {
      runtime.dispatch({type: 'setChartType', chartId, chartType: 'renko'});
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId,
        patch: {renko: {brick_size: 2.5}},
      });
    });
    runtime.flush();

    const reloaded = createRuntime(() => [], DEMO);
    const restored = activeChart(reloaded.workspace.get());
    expect(restored.chart_type).toBe('renko');
    expect(restored.settings?.renko?.brick_size).toBe(2.5);
    reloaded.flush();
  });
});

describe('Renko chart pane', () => {
  it('feeds bricks through the chart seam when Renko is selected', async () => {
    const {runtime, chartId, batch} = await paneRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <PaneHost runtime={runtime} />
      </RuntimeProvider>
    );
    const port = await fakePort(runtime, chartId);
    await waitFor(() => void expect(port.bars).toHaveLength(30));
    const raw = batch.candles.map(toChartBar);

    selectRenko(runtime, chartId, 2);
    const expected = toRenkoBricks(raw, 2);
    expect(expected.length).toBeGreaterThan(0);
    await waitFor(() => void expect(port.bars).toEqual(expected));
    for (const brick of port.bars) {
      expect(Math.abs(brick.close - brick.open)).toBe(2);
      expect(brick.high).toBe(Math.max(brick.open, brick.close));
      expect(brick.low).toBe(Math.min(brick.open, brick.close));
    }

    // Switching back to candles restores the raw series through the seam.
    act(() => {
      runtime.dispatch({type: 'setChartType', chartId, chartType: 'candles'});
    });
    await waitFor(() => void expect(port.bars).toEqual(raw));
    runtime.flush();
  });

  it('keeps raw bars in the series cache while Renko bricks are shown', async () => {
    const {runtime, chartId, batch} = await paneRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <PaneHost runtime={runtime} />
      </RuntimeProvider>
    );
    const port = await fakePort(runtime, chartId);
    await waitFor(() => void expect(port.bars).toHaveLength(30));
    const chart = activeChart(runtime.workspace.get());

    selectRenko(runtime, chartId, 2);
    await waitFor(() => void expect(port.bars.length).toBeLessThan(30));

    const cached = seriesCache(runtime).get(
      seriesKey(chart.instrument_id, chart.timeframe, chart.feed_mode)
    );
    expect(cached?.bars).toEqual(batch.candles.map(toChartBar));
    runtime.flush();
  });

  it('re-feeds bricks when a streamed candle arrives', async () => {
    const {runtime, chartId, batch, deliver} = await paneRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <PaneHost runtime={runtime} />
      </RuntimeProvider>
    );
    const port = await fakePort(runtime, chartId);
    await waitFor(() => void expect(port.bars).toHaveLength(30));

    selectRenko(runtime, chartId, 2);
    const raw = batch.candles.map(toChartBar);
    await waitFor(() => void expect(port.bars).toEqual(toRenkoBricks(raw, 2)));

    const last = batch.candles.at(-1);
    if (!last) throw new Error('no fixture candle');
    const updated: Candle = {...last, high: '140', close: '140'};
    act(() => {
      deliver({
        type: 'candle.updated',
        event_id: 'live',
        schema_version: 1,
        sequence: 1,
        event_ts_ms: Date.now(),
        payload: updated,
      });
    });
    const rawUpdated = [
      ...batch.candles.slice(0, -1).map(toChartBar),
      toChartBar(updated),
    ];
    await waitFor(
      () => void expect(port.bars).toEqual(toRenkoBricks(rawUpdated, 2))
    );
    runtime.flush();
  });
});
