/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Effects of the chart settings: the appearance each setting
 * gives the chart port, time zones, large numbers, the price-scale labels,
 * the status line, and the settings dialog (change, cancel, apply to all,
 * defaults and reset), with the chart library replaced by `FakeChartPort`.
 */

import {
  DEFAULT_CHART_THEME,
  FakeChartPort,
  type ChartBar,
} from '@joseph/chart-core';
import type {BarCalendar} from '@joseph/contracts';
import {activeChart} from '@joseph/terminal-shell';
import {act, fireEvent, render, waitFor} from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {composeFeatures} from '../composition/features';
import {createRuntime} from '../composition/runtime';
import {
  appearanceFor,
  compactNumber,
  groupNumber,
  largeNumberStyle,
  parseLargeNumberStyles,
  resolveTimeZone,
  timeZoneChoices,
} from './chart-appearance';
import {ChartPane} from './chart-pane';
import {ChartSettingsDialog} from './chart-settings-dialog';
import {barChangeText, formatVolume} from './format';
import {RuntimeProvider} from './runtime-context';
import {
  SCALE_LABELS_LAYER_ID,
  previousClose,
  scaleLabelLayer,
  visibleExtremes,
} from './scale-labels';

vi.mock('@joseph/chart-core/lwc', async () => {
  const core = await import('@joseph/chart-core');
  return {createLwcChartPort: () => new core.FakeChartPort()};
});

// Runtimes save workspaces and defaults in the browser storage; each test
// starts from an empty one.
beforeEach(() => void localStorage.clear());

/** DEMO configuration. */
const DEMO = {
  marketApiUrl: null,
  marketWsUrl: null,
  executionApiUrl: null,
  executionWsUrl: null,
  devToken: null,
  demo: true,
};

/**
 * Builds a one-minute bar.
 * @param minute Minutes after the epoch.
 * @param close Close (open is one below, high and low one around).
 * @return Bar.
 */
function bar(minute: number, close: number): ChartBar {
  return {
    timeMs: minute * 60_000,
    open: close - 1,
    high: close + 1,
    low: close - 2,
    close,
    volume: 10,
    final: true,
  };
}

describe('appearanceFor', () => {
  it('follows the theme without settings', () => {
    const look = appearanceFor(undefined, DEFAULT_CHART_THEME, 'dark', 'X');
    expect(look.colors.up).toBe(DEFAULT_CHART_THEME.bid);
    expect(look.colors.background).toBe(DEFAULT_CHART_THEME.background);
    expect(look.watermark).toBeNull();
    expect(look.marginTop).toBeCloseTo(0.1);
    expect(look.scalePlacement).toBe('right');
  });

  it('applies the colours of the theme shown only', () => {
    const settings = {
      colors: {dark: {up: '#00ff00'}, light: {up: '#008800'}},
    };
    const dark = appearanceFor(settings, DEFAULT_CHART_THEME, 'dark', 'X');
    const light = appearanceFor(settings, DEFAULT_CHART_THEME, 'light', 'X');
    expect(dark.colors.up).toBe('#00ff00');
    // Borders and wicks follow the body colour unless set.
    expect(dark.colors.wickUp).toBe('#00ff00');
    expect(light.colors.up).toBe('#008800');
  });

  it('maps each setting to the port', () => {
    const look = appearanceFor(
      {
        symbol: {body_visible: false, precision: 3, line_width: 4},
        scales: {
          auto: false,
          invert: true,
          lock_ratio: true,
          price_only: true,
          placement: 'left',
          merge_compare: true,
          labels: {symbol_last: false, indicator_values: false},
        },
        lines: {grid_vert: false, watermark: true, text_size: 14},
        canvas: {background: 'gradient', margin_right: 20},
      },
      DEFAULT_CHART_THEME,
      'dark',
      'BTCUSD, 5m'
    );
    expect(look).toEqual(
      expect.objectContaining({
        bodyVisible: false,
        precision: 3,
        lineWidth: 4,
        autoScale: false,
        invertScale: true,
        lockRatio: true,
        priceOnly: true,
        scalePlacement: 'left',
        mergeCompare: true,
        lastPriceLabel: false,
        indicatorLabels: false,
        gridVert: false,
        watermark: 'BTCUSD, 5m',
        textSize: 14,
        rightOffset: 20,
      })
    );
    expect(look.colors.backgroundBottom).not.toBeNull();
  });
});

describe('time zones', () => {
  const exchange = {
    continuous: false,
    timeZone: 'America/New_York',
  } as unknown as BarCalendar;
  const crypto = {continuous: true, timeZone: 'UTC'} as unknown as BarCalendar;

  it('resolves the setting for the chart port', () => {
    expect(resolveTimeZone('exchange', exchange)).toBeUndefined();
    expect(resolveTimeZone('UTC', exchange)).toBe('UTC');
    expect(resolveTimeZone('UTC', crypto)).toBeUndefined();
    expect(resolveTimeZone('Asia/Kolkata', crypto)).toBe('Asia/Kolkata');
    expect(resolveTimeZone('local', crypto)).toEqual(expect.any(String));
  });

  it('offers exchange, UTC, local and cities', () => {
    const values = timeZoneChoices().map(choice => choice.value);
    expect(values.slice(0, 3)).toEqual(['exchange', 'UTC', 'local']);
    expect(values).toContain('Asia/Kolkata');
    expect(values).toContain('Europe/London');
  });
});

describe('large numbers', () => {
  it('defaults India to lakhs and crores and keeps saved styles', () => {
    expect(largeNumberStyle({}, 'in')).toBe('indian');
    expect(largeNumberStyle({}, 'us')).toBe('western');
    expect(largeNumberStyle({in: 'western'}, 'in')).toBe('western');
    expect(largeNumberStyle({}, null)).toBe('western');
    expect(
      parseLargeNumberStyles('{"in":"western","us":"x","zz":"indian"}')
    ).toEqual({in: 'western'});
    expect(parseLargeNumberStyles('{bad')).toEqual({});
  });

  it('groups digits and abbreviates in the market style', () => {
    expect(groupNumber(12345678, 0, 'indian')).toBe('1,23,45,678');
    expect(groupNumber(12345678, 0, 'western')).toBe('12,345,678');
    expect(compactNumber(12_500_000, 'indian')).toBe('1.3Cr');
    expect(compactNumber(250_000, 'indian')).toBe('2.5L');
    expect(compactNumber(12_500_000, 'western')).toBe('12.5M');
    // Only the fields the formatter reads.
    const raw: unknown = {
      instrument_id: 'nse:stock:RELIANCE',
      tick_size: '0.05',
      key: {market_type: 'stock'},
    };
    const stock = raw as Parameters<typeof formatVolume>[1];
    expect(formatVolume(12345678, stock, 'indian')).toBe('1,23,45,678 sh');
    expect(formatVolume(12345678, stock)).toBe('12,345,678 sh');
  });
});

describe('status line change', () => {
  it('shows the change against the previous close', () => {
    expect(barChangeText({close: 110}, 100, null)).toBe('+10.00 (+10.00%)');
    expect(barChangeText({close: 95}, 100, null)).toBe('−5.00 (−5.00%)');
    expect(barChangeText(null, 100, null)).toBe('—');
  });
});

describe('scale labels', () => {
  const calendar = {floor: (_tf: string, t: number) => t - (t % 86_400_000)};

  it('finds the previous session close and the extremes in view', () => {
    const day = 24 * 60;
    const bars = [
      bar(day - 2, 50),
      bar(day - 1, 51),
      bar(day, 60),
      bar(day + 1, 61),
    ];
    expect(previousClose(bars, '1m', calendar)).toBe(51);
    expect(previousClose(bars, '1d', calendar)).toBe(60);
    expect(previousClose(bars.slice(2), '1m', calendar)).toBeNull();
    expect(visibleExtremes(bars, (day - 1) * 60_000, day * 60_000)).toEqual({
      high: 61,
      low: 49,
    });
    expect(visibleExtremes(bars, 0, 1)).toBeNull();
  });

  it('builds a price line per label that is on', () => {
    const layer = scaleLabelLayer(
      {previousClose: 51, high: 61, low: 49, bid: '60.95', ask: '61.05'},
      {previous_close: true, high_low: true, bid_ask: true},
      2
    );
    expect(layer.layerId).toBe(SCALE_LABELS_LAYER_ID);
    expect(
      layer.models.map(m => [m.id, m.kind === 'price-line' && m.price])
    ).toEqual([
      ['prev-close', '51.00'],
      ['high', '61.00'],
      ['low', '49.00'],
      ['bid', '60.95'],
      ['ask', '61.05'],
    ]);
    const off = scaleLabelLayer(
      {previousClose: 51, high: 61, low: 49, bid: null, ask: null},
      {previous_close: false, high_low: false, bid_ask: true},
      2
    );
    expect(off.models).toEqual([]);
  });
});

describe('chart pane settings', () => {
  it('sends the settings to the chart port and hides status line parts', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    vi.spyOn(runtime.clients.marketStream, 'subscribe').mockReturnValue(
      () => undefined
    );
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    runtime.dispatch({
      type: 'patchChartSettings',
      chartId,
      patch: {
        scales: {invert: true, labels: {high_low: true, countdown: true}},
        status_line: {volume: false, change: true},
        symbol: {time_zone: 'Asia/Tokyo'},
      },
    });
    const chart = activeChart(runtime.workspace.get());
    const view = render(
      <RuntimeProvider runtime={runtime}>
        <ChartPane
          chart={chart}
          active
          runtime={runtime}
          onMenu={() => undefined}
        />
      </RuntimeProvider>
    );
    const port = await waitFor(() => {
      const found = runtime.charts.get(chartId);
      if (!(found instanceof FakeChartPort)) throw new Error('no chart');
      return found;
    });
    await waitFor(() => void expect(port.bars.length).toBeGreaterThan(0));
    expect(port.appearance?.invertScale).toBe(true);
    expect(port.config?.timeZone).toBe('Asia/Tokyo');
    const first = port.bars[0]?.timeMs ?? 0;
    const last = port.bars.at(-1)?.timeMs ?? 0;
    act(
      () => void port.emit('visibleRangeChange', {fromMs: first, toMs: last})
    );
    await waitFor(
      () => void expect(port.layers.get(SCALE_LABELS_LAYER_ID)).toBeTruthy()
    );
    expect(port.countdown).toMatch(/\d/);
    expect(view.queryByTestId('bar-volume')).toBeNull();
    expect(view.getByTestId('bar-change')).toBeTruthy();
    expect(
      view.getByTestId('scale-btn-auto').getAttribute('aria-pressed')
    ).toBe('true');
    // The toggle under the price scale saves auto scale off.
    fireEvent.click(view.getByTestId('scale-btn-auto'));
    expect(activeChart(runtime.workspace.get()).settings?.scales?.auto).toBe(
      false
    );
    // A drag on the price scale (reported by the port) is saved too.
    act(() => void port.emit('autoScaleChange', {autoScale: true}));
    expect(activeChart(runtime.workspace.get()).settings?.scales?.auto).toBe(
      true
    );
  });
});

describe('chart settings dialog', () => {
  it('previews changes, restores them on cancel and keeps them on OK', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    runtime.chartSettingsDialog.set({chartId, tab: 'scales'});
    const view = render(
      <RuntimeProvider runtime={runtime}>
        <ChartSettingsDialog />
      </RuntimeProvider>
    );
    const user = userEvent.setup();
    await user.click(view.getByTestId('chart-setting-invert'));
    expect(activeChart(runtime.workspace.get()).settings?.scales?.invert).toBe(
      true
    );
    fireEvent.click(view.getByTestId('chart-settings-cancel'));
    expect(activeChart(runtime.workspace.get()).settings).toBeUndefined();
    expect(runtime.chartSettingsDialog.get()).toBeNull();

    act(() => void runtime.chartSettingsDialog.set({chartId, tab: 'status'}));
    await user.click(view.getByTestId('chart-setting-status-volume'));
    fireEvent.click(view.getByTestId('chart-settings-ok'));
    expect(
      activeChart(runtime.workspace.get()).settings?.status_line?.volume
    ).toBe(false);
  });

  it('applies to all charts, saves defaults for new charts and resets', async () => {
    const runtime = createRuntime(composeFeatures, DEMO);
    await runtime.registry.activateAll();
    runtime.dispatch({type: 'setLayout', layout: '2h'});
    const chartId = activeChart(runtime.workspace.get()).chart_id;
    runtime.chartSettingsDialog.set({chartId, tab: 'scales'});
    const view = render(
      <RuntimeProvider runtime={runtime}>
        <ChartSettingsDialog />
      </RuntimeProvider>
    );
    await userEvent.setup().click(view.getByTestId('chart-setting-grid-vert'));
    fireEvent.click(view.getByTestId('chart-settings-apply-all'));
    for (const chart of runtime.workspace.get().charts) {
      expect(chart.settings?.lines?.grid_vert).toBe(false);
    }
    fireEvent.change(view.getByTestId('chart-settings-template'), {
      target: {value: 'save-default'},
    });
    fireEvent.change(view.getByTestId('chart-settings-template'), {
      target: {value: 'factory'},
    });
    expect(activeChart(runtime.workspace.get()).settings).toBeUndefined();
    fireEvent.click(view.getByTestId('chart-settings-ok'));
    runtime.dispatch({type: 'addChart', chartId: 'chart-new'});
    expect(
      activeChart(runtime.workspace.get()).settings?.lines?.grid_vert
    ).toBe(false);
  });
});
