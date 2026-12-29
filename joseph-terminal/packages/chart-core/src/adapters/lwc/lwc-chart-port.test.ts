/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests of the Lightweight Charts port's volume series across
 * instrument switches, driven against a fake `IChartApi`. The history
 * effect and the series effect can run in either order on a switch, and
 * the rebuilt volume series must receive the new instrument's bars in
 * both.
 */

import {describe, expect, it, vi} from 'vitest';
import {CandlestickSeries, HistogramSeries} from 'lightweight-charts';
import {LwcChartPort} from './lwc-chart-port';
import type {ChartBar, SeriesConfig} from '../../chart-port';

const T0 = Date.UTC(2026, 11, 29, 12, 0, 0);
const FIVE_MIN = 300_000;

/**
 * Builds a synthetic bar for the given offset from the test epoch.
 * @param i Bar offset in 5-minute steps.
 * @return Bar with rising prices and volume.
 */
function bar(i: number): ChartBar {
  return {
    timeMs: T0 + i * FIVE_MIN,
    open: 100 + i,
    high: 101 + i,
    low: 99 + i,
    close: 100.5 + i,
    volume: 10 + i,
    final: true,
  };
}

/**
 * Builds a 5m candlestick series configuration for an instrument.
 * @param instrumentId Instrument to show.
 * @return Series configuration with the volume pane on.
 */
function config(instrumentId: string): SeriesConfig {
  return {
    instrumentId,
    timeframe: '5m',
    chartType: 'candles',
    priceScale: 'linear',
    tickSize: '0.1',
    showVolume: true,
  };
}

/** Recording stand-in for an LWC series API. */
interface FakeSeries {
  kind: string;
  pane: number;
  data: unknown[];
  updates: unknown[];
  removed: boolean;
  priceScaleApi: {
    applyOptions: ReturnType<typeof vi.fn>;
    options: ReturnType<typeof vi.fn>;
  };
}

/**
 * Creates a recording fake series of the given kind in a pane.
 * @param kind Series kind label recorded for assertions.
 * @param pane Pane index the series belongs to.
 * @return Fake series whose `setData` and `update` calls are recorded.
 */
function makeSeries(kind: string, pane: number): FakeSeries {
  const series: FakeSeries = {
    kind,
    pane,
    data: [],
    updates: [],
    removed: false,
    priceScaleApi: {
      applyOptions: vi.fn(),
      options: vi.fn(() => ({autoScale: true, mode: 0})),
    },
  };
  return new Proxy(series, {
    get(target, prop, receiver) {
      if (prop === 'setData') {
        return (data: unknown[]) => {
          target.data = data;
        };
      }
      if (prop === 'update') {
        return (data: unknown) => {
          target.updates.push(data);
        };
      }
      if (prop === 'priceScale') {
        return () => target.priceScaleApi;
      }
      if (prop === 'applyOptions') {
        return vi.fn();
      }
      if (prop === 'attachPrimitive' || prop === 'detachPrimitive') {
        return vi.fn();
      }
      if (prop === 'removePriceLine' || prop === 'createPriceLine') {
        return vi.fn();
      }
      if (prop === 'priceToCoordinate' || prop === 'coordinateToPrice') {
        return () => null;
      }
      if (prop === 'seriesType') {
        return () => target.kind;
      }
      if (prop === 'options') {
        return () => ({});
      }
      const value = Reflect.get(target, prop, receiver);
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });
}

/**
 * Creates a fake chart pane holding a live list of its series.
 * @return Fake pane whose `getSeries` reflects added and removed series.
 */
function makeFakePane() {
  const pane: {
    series: FakeSeries[];
    getSeries: () => FakeSeries[];
    setStretchFactor: ReturnType<typeof vi.fn>;
    getStretchFactor: ReturnType<typeof vi.fn>;
  } = {
    series: [],
    getSeries: () => pane.series,
    setStretchFactor: vi.fn(),
    getStretchFactor: vi.fn(() => 1),
  };
  return pane;
}

/**
 * Creates a fake `IChartApi` that records every series it creates.
 * @return Fake chart, its panes and every series created through it.
 */
function makeFakeChart() {
  const panes: Array<ReturnType<typeof makeFakePane>> = [makeFakePane()];
  const allSeries: FakeSeries[] = [];
  const chart = {
    panes: () => panes,
    paneSize: () => ({width: 1000, height: 400}),
    addSeries: vi.fn(
      (definition: unknown, _options?: unknown, paneIndex?: number) => {
        const pane = paneIndex ?? 0;
        while (panes.length <= pane) {
          panes.push(makeFakePane());
        }
        const kind =
          definition === HistogramSeries
            ? 'Histogram'
            : definition === CandlestickSeries
              ? 'Candlestick'
              : 'Other';
        const series = makeSeries(kind, pane);
        panes[pane]?.series.push(series);
        allSeries.push(series);
        return series;
      }
    ),
    removeSeries: vi.fn((series: FakeSeries) => {
      series.removed = true;
      for (const pane of panes) {
        const index = pane.series.indexOf(series);
        if (index >= 0) {
          pane.series.splice(index, 1);
        }
      }
    }),
    removePane: vi.fn((index: number) => {
      panes.splice(index, 1);
    }),
    priceScale: vi.fn(() => ({
      applyOptions: vi.fn(),
      options: vi.fn(() => ({autoScale: true, mode: 0})),
      width: () => 66,
      getVisibleRange: () => ({from: 0, to: 1}),
    })),
    timeScale: vi.fn(() => ({
      applyOptions: vi.fn(),
      getVisibleLogicalRange: () => ({from: 0, to: 10}),
      setVisibleLogicalRange: vi.fn(),
      width: () => 1000,
      height: () => 28,
      logicalToCoordinate: () => 10,
      coordinateToLogical: () => null,
      fitContent: vi.fn(),
      subscribeVisibleLogicalRangeChange: vi.fn(),
      unsubscribeVisibleLogicalRangeChange: vi.fn(),
    })),
    applyOptions: vi.fn(),
    subscribeCrosshairMove: vi.fn(),
    unsubscribeCrosshairMove: vi.fn(),
    setCrosshairPosition: vi.fn(),
    clearCrosshairPosition: vi.fn(),
    remove: vi.fn(),
  };
  return {chart, panes, allSeries};
}

describe('LwcChartPort volume on instrument switch', () => {
  it('pushes volume data after switching instruments', () => {
    const port = new LwcChartPort();
    const {chart, allSeries} = makeFakeChart();
    (port as unknown as {chart: unknown}).chart = chart;
    port.setSeries(config('binance:perp:BTCUSDT'));
    const btcBars = Array.from({length: 5}, (_, i) => bar(i));
    port.setBars(btcBars);
    const volumeAfterBtc = allSeries.filter(s => s.kind === 'Histogram');
    expect(volumeAfterBtc.length).toBeGreaterThan(0);
    expect(volumeAfterBtc[volumeAfterBtc.length - 1]?.data).toHaveLength(5);

    port.setSeries(config('binance:perp:ETHUSDT'));
    port.setBars([]);
    const ethBars = Array.from({length: 5}, (_, i) => bar(100 + i));
    port.setBars(ethBars);

    const liveVolume = allSeries.filter(
      s => s.kind === 'Histogram' && !s.removed
    );
    expect(liveVolume.length).toBeGreaterThan(0);
    expect(liveVolume[liveVolume.length - 1]?.data).toHaveLength(5);
  });

  it('pushes volume data when setBars arrives before setSeries (history first)', () => {
    const port = new LwcChartPort();
    const {chart, allSeries} = makeFakeChart();
    (port as unknown as {chart: unknown}).chart = chart;
    port.setSeries(config('binance:perp:BTCUSDT'));
    port.setBars(Array.from({length: 5}, (_, i) => bar(i)));

    // History effect runs before the setSeries effect on instrument change.
    const ethBars = Array.from({length: 5}, (_, i) => bar(100 + i));
    port.setBars(ethBars);
    port.setSeries(config('binance:perp:ETHUSDT'));

    const liveVolume = allSeries.filter(
      s => s.kind === 'Histogram' && !s.removed
    );
    expect(liveVolume.length).toBeGreaterThan(0);
    expect(liveVolume[liveVolume.length - 1]?.data).toHaveLength(5);
  });

  it('enables autoscale on the rebuilt volume pane scale', () => {
    const port = new LwcChartPort();
    const {chart, allSeries} = makeFakeChart();
    (port as unknown as {chart: unknown}).chart = chart;
    port.setSeries(config('binance:perp:BTCUSDT'));
    port.setBars(Array.from({length: 5}, (_, i) => bar(i)));
    port.setSeries(config('binance:perp:ETHUSDT'));
    port.setBars(Array.from({length: 5}, (_, i) => bar(100 + i)));

    const liveVolume = allSeries.filter(
      s => s.kind === 'Histogram' && !s.removed
    );
    expect(liveVolume.length).toBeGreaterThan(0);
    // A rebuilt volume pane inherits the removed pane's scale with
    // autoscale off; the port must turn it back on or the series keeps
    // its data but never paints.
    expect(
      liveVolume[liveVolume.length - 1]?.priceScaleApi.applyOptions
    ).toHaveBeenCalledWith(expect.objectContaining({autoScale: true}));
  });

  it('enables autoscale on a study pane scale', () => {
    const port = new LwcChartPort();
    const {chart, allSeries} = makeFakeChart();
    (port as unknown as {chart: unknown}).chart = chart;
    port.setSeries(config('binance:perp:BTCUSDT'));
    port.setBars(Array.from({length: 5}, (_, i) => bar(i)));
    port.setStudyPane({
      id: 'study:chart-1:builtin:rsi',
      title: 'RSI',
      style: 'line',
      points: Array.from({length: 5}, (_, i) => ({
        timeMs: T0 + i * FIVE_MIN,
        value: 40 + i,
      })),
    });

    const study = allSeries.filter(s => s.pane > 1 && !s.removed);
    expect(study.length).toBeGreaterThan(0);
    expect(
      study[study.length - 1]?.priceScaleApi.applyOptions
    ).toHaveBeenCalledWith(expect.objectContaining({autoScale: true}));
  });
});
