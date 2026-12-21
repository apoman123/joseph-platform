/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Integration tests for the Kagi, Line Break and Point &
 * Figure chart styles: the style selector, persistence across a reload and
 * the transforms feeding the chart port through the existing feed seam,
 * with streamed re-feeds and the raw series cache. The chart library is
 * replaced by `FakeChartPort` (jsdom).
 */

import {
  DEFAULT_LINE_BREAK_LINES,
  DEFAULT_PNF_REVERSAL,
  FakeChartPort,
  autoBoxSize,
  toKagiStrokes,
  toLineBreaks,
  toPointFigureColumns,
} from '@joseph/chart-core';
import {
  type Candle,
  type CandleBatch,
  type ChartType,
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
 * Builds the fixture closing prices: 20 bars rising one at a time from
 * 100, then 20 bars falling one and a half at a time, so every transform
 * has more than one element to build.
 * @return Closing prices, oldest first.
 */
function fixtureCloses(): number[] {
  const closes: number[] = [];
  for (let index = 0; index < 20; index += 1) {
    closes.push(100 + index);
  }
  for (let index = 1; index <= 20; index += 1) {
    closes.push(119 - 1.5 * index);
  }
  return closes;
}

/**
 * Builds a deterministic fixture batch from closing prices: every bar
 * opens at the previous close (the first at its own close), spans its
 * open and close and carries unit volume.
 * @param instrumentId Chart instrument.
 * @param timeframe Chart timeframe.
 * @param closes Closing prices, oldest first.
 * @return Candle batch.
 */
function fixtureBatch(
  instrumentId: string,
  timeframe: Timeframe,
  closes: readonly number[]
): CandleBatch {
  const candles: Candle[] = [];
  let previous = Number.NaN;
  let index = 0;
  for (const close of closes) {
    const open = index === 0 ? close : previous;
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
    previous = close;
    index += 1;
  }
  return {
    schema_version: 1,
    instrument_id: instrumentId,
    timeframe,
    candles,
    feed_state: 'DEMO',
    source: 'mock',
    as_of_ms: BASE_MS + closes.length * 60_000,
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
  const closes = fixtureCloses();
  const batch = fixtureBatch(chart.instrument_id, chart.timeframe, closes);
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
 * Switches the chart to one of the transformed styles.
 * @param runtime Runtime.
 * @param chartId Chart id.
 * @param chartType Style to select.
 */
function selectTransform(
  runtime: TerminalRuntime,
  chartId: string,
  chartType: ChartType
): void {
  act(() => {
    runtime.dispatch({type: 'setChartType', chartId, chartType});
  });
}

beforeEach(() => void localStorage.clear());

describe('transform chart styles', () => {
  it('lists Kagi, Line Break and Point & Figure in the style selector', async () => {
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
    expect(values).toContain('kagi');
    expect(values).toContain('line_break');
    expect(values).toContain('point_figure');

    fireEvent.change(select, {target: {value: 'kagi'}});
    await waitFor(
      () =>
        void expect(activeChart(runtime.workspace.get()).chart_type).toBe(
          'kagi'
        )
    );
    // The Kagi style shows its own reversal field, not the Renko one.
    expect(screen.getByTestId('kagi-reversal')).toBeInTheDocument();
    expect(screen.queryByTestId('renko-brick-size')).toBeNull();
    runtime.flush();
  });

  it('restores the chart type after a reload', () => {
    const runtime = createRuntime(() => [], DEMO);
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    act(() => {
      runtime.dispatch({
        type: 'setChartType',
        chartId,
        chartType: 'point_figure',
      });
    });
    runtime.flush();

    const reloaded = createRuntime(() => [], DEMO);
    expect(activeChart(reloaded.workspace.get()).chart_type).toBe(
      'point_figure'
    );
    reloaded.flush();
  });
});

describe('transform chart pane', () => {
  it('feeds transformed series through the chart seam', async () => {
    const {runtime, chartId, batch} = await paneRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <PaneHost runtime={runtime} />
      </RuntimeProvider>
    );
    const port = await fakePort(runtime, chartId);
    await waitFor(() => void expect(port.bars).toHaveLength(40));
    const raw = batch.candles.map(toChartBar);
    const box = autoBoxSize(raw);

    selectTransform(runtime, chartId, 'kagi');
    const strokes = toKagiStrokes(raw, box);
    expect(strokes.length).toBeGreaterThan(1);
    await waitFor(() => void expect(port.bars).toEqual(strokes));

    selectTransform(runtime, chartId, 'line_break');
    const lines = toLineBreaks(raw, DEFAULT_LINE_BREAK_LINES);
    expect(lines.length).toBeGreaterThan(1);
    await waitFor(() => void expect(port.bars).toEqual(lines));

    selectTransform(runtime, chartId, 'point_figure');
    const columns = toPointFigureColumns(raw, box, DEFAULT_PNF_REVERSAL);
    expect(columns.length).toBeGreaterThan(1);
    await waitFor(() => void expect(port.bars).toEqual(columns));

    // Switching back to candles restores the raw series through the seam.
    selectTransform(runtime, chartId, 'candles');
    await waitFor(() => void expect(port.bars).toEqual(raw));
    runtime.flush();
  });

  it('keeps raw bars in the series cache while transformed series show', async () => {
    const {runtime, chartId, batch} = await paneRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <PaneHost runtime={runtime} />
      </RuntimeProvider>
    );
    const port = await fakePort(runtime, chartId);
    await waitFor(() => void expect(port.bars).toHaveLength(40));
    const chart = activeChart(runtime.workspace.get());

    selectTransform(runtime, chartId, 'line_break');
    await waitFor(() => void expect(port.bars.length).toBeLessThan(40));

    const cached = seriesCache(runtime).get(
      seriesKey(chart.instrument_id, chart.timeframe, chart.feed_mode)
    );
    expect(cached?.bars).toEqual(batch.candles.map(toChartBar));
    runtime.flush();
  });

  it('feeds transformed series with the saved style settings', async () => {
    const {runtime, chartId, batch} = await paneRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <PaneHost runtime={runtime} />
      </RuntimeProvider>
    );
    const port = await fakePort(runtime, chartId);
    await waitFor(() => void expect(port.bars).toHaveLength(40));
    const raw = batch.candles.map(toChartBar);

    // A fixed Kagi reversal replaces the automatic box size.
    act(() => {
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId,
        patch: {kagi: {reversal: 4}},
      });
      runtime.dispatch({type: 'setChartType', chartId, chartType: 'kagi'});
    });
    await waitFor(() => void expect(port.bars).toEqual(toKagiStrokes(raw, 4)));

    // A fixed Line Break count replaces the factory default.
    act(() => {
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId,
        patch: {line_break: {lines: 2}},
      });
      runtime.dispatch({
        type: 'setChartType',
        chartId,
        chartType: 'line_break',
      });
    });
    await waitFor(() => void expect(port.bars).toEqual(toLineBreaks(raw, 2)));

    // A fixed Point & Figure box size and reversal replace the automatic
    // ones.
    act(() => {
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId,
        patch: {point_figure: {box_size: 3, reversal: 2}},
      });
      runtime.dispatch({
        type: 'setChartType',
        chartId,
        chartType: 'point_figure',
      });
    });
    await waitFor(
      () => void expect(port.bars).toEqual(toPointFigureColumns(raw, 3, 2))
    );

    // Clearing the settings returns the transforms to their automatic
    // values and defaults.
    act(() => {
      runtime.dispatch({
        type: 'patchChartSettings',
        chartId,
        patch: {point_figure: {box_size: null, reversal: null}},
      });
    });
    await waitFor(
      () =>
        void expect(port.bars).toEqual(
          toPointFigureColumns(raw, autoBoxSize(raw), DEFAULT_PNF_REVERSAL)
        )
    );
    runtime.flush();
  });

  it('re-feeds the transformed series when a streamed candle arrives', async () => {
    const {runtime, chartId, batch, deliver} = await paneRuntime();
    render(
      <RuntimeProvider runtime={runtime}>
        <PaneHost runtime={runtime} />
      </RuntimeProvider>
    );
    const port = await fakePort(runtime, chartId);
    await waitFor(() => void expect(port.bars).toHaveLength(40));

    selectTransform(runtime, chartId, 'kagi');
    const raw = batch.candles.map(toChartBar);
    await waitFor(
      () => void expect(port.bars).toEqual(toKagiStrokes(raw, autoBoxSize(raw)))
    );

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
      () =>
        void expect(port.bars).toEqual(
          toKagiStrokes(rawUpdated, autoBoxSize(rawUpdated))
        )
    );
    runtime.flush();
  });
});
