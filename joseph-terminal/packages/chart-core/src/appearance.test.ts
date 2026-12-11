/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Chart appearance: the library options each setting gives,
 * price-scale modes, label time zones and colouring on the previous close.
 */

import type {BarCalendar} from '@joseph/contracts';
import {ColorType, LineStyle, PriceScaleMode} from 'lightweight-charts';
import {describe, expect, it} from 'vitest';
import {
  chartOptionsFor,
  scaleModeFor,
  seriesStyleFor,
} from './adapters/lwc/lwc-chart-port';
import {barRises, defaultAppearance, labelTimeZone} from './appearance';
import type {ChartAppearance, ChartBar} from './chart-port';
import {DEFAULT_CHART_THEME} from './theme';

/**
 * Returns the default appearance with some values changed.
 * @param patch Values to change.
 * @return Appearance.
 */
function look(patch: Partial<ChartAppearance> = {}): ChartAppearance {
  return {...defaultAppearance(DEFAULT_CHART_THEME), ...patch};
}

/**
 * Builds a bar.
 * @param open Open.
 * @param close Close.
 * @return Bar.
 */
function bar(open: number, close: number): ChartBar {
  return {
    timeMs: 0,
    open,
    high: Math.max(open, close),
    low: Math.min(open, close),
    close,
    volume: 1,
    final: true,
  };
}

describe('defaultAppearance', () => {
  it('takes its colours from the theme', () => {
    const a = defaultAppearance(DEFAULT_CHART_THEME);
    expect(a.colors.up).toBe(DEFAULT_CHART_THEME.bid);
    expect(a.colors.down).toBe(DEFAULT_CHART_THEME.ask);
    expect(a.colors.background).toBe(DEFAULT_CHART_THEME.background);
    expect(a.colors.backgroundBottom).toBeNull();
    expect(a.scalePlacement).toBe('right');
    expect(a.lastPriceLabel && a.lastPriceLine && a.autoScale).toBe(true);
  });
});

describe('chartOptionsFor', () => {
  it('paints a solid or gradient background', () => {
    expect(chartOptionsFor(look()).layout?.background).toEqual({
      type: ColorType.Solid,
      color: DEFAULT_CHART_THEME.background,
    });
    const gradient = look({
      colors: {
        ...look().colors,
        background: '#111111',
        backgroundBottom: '#222222',
      },
    });
    expect(chartOptionsFor(gradient).layout?.background).toEqual({
      type: ColorType.VerticalGradient,
      topColor: '#111111',
      bottomColor: '#222222',
    });
  });

  it('hides grid lines, styles the crosshair and sizes text and margins', () => {
    const options = chartOptionsFor(
      look({
        gridVert: false,
        crosshairStyle: 'solid',
        textSize: 14,
        rightOffset: 20,
      })
    );
    expect(options.grid?.vertLines?.visible).toBe(false);
    expect(options.grid?.horzLines?.visible).toBe(true);
    expect(options.crosshair?.vertLine?.style).toBe(LineStyle.Solid);
    expect(options.crosshair?.horzLine?.style).toBe(LineStyle.Solid);
    expect(options.layout?.fontSize).toBe(14);
    expect(options.timeScale?.rightOffset).toBe(20);
  });
});

describe('seriesStyleFor', () => {
  it('turns candle bodies, borders and wicks on and off', () => {
    const style = seriesStyleFor(
      'candles',
      look({bodyVisible: false, bordersVisible: true, wicksVisible: false})
    );
    expect(style.upColor).toBe('rgba(0, 0, 0, 0)');
    expect(style.borderVisible).toBe(true);
    expect(style.wickVisible).toBe(false);
  });

  it('switches the last price label and line separately', () => {
    const style = seriesStyleFor(
      'bars',
      look({lastPriceLabel: false, lastPriceLine: true})
    );
    expect(style.lastValueVisible).toBe(false);
    expect(style.priceLineVisible).toBe(true);
  });

  it('colours and sizes line and area charts', () => {
    const colors = {...look().colors, line: '#336699'};
    expect(seriesStyleFor('line', look({colors, lineWidth: 3}))).toEqual(
      expect.objectContaining({color: '#336699', lineWidth: 3})
    );
    expect(seriesStyleFor('area', look({colors}))).toEqual(
      expect.objectContaining({
        lineColor: '#336699',
        topColor: 'rgba(51, 102, 153, 0.28)',
      })
    );
  });
});

describe('scaleModeFor', () => {
  it('maps every mode and shows percent for merged comparisons', () => {
    expect(scaleModeFor('linear', false)).toBe(PriceScaleMode.Normal);
    expect(scaleModeFor('log', false)).toBe(PriceScaleMode.Logarithmic);
    expect(scaleModeFor('percent', false)).toBe(PriceScaleMode.Percentage);
    expect(scaleModeFor('indexed', false)).toBe(PriceScaleMode.IndexedTo100);
    expect(scaleModeFor('log', true)).toBe(PriceScaleMode.Percentage);
    expect(scaleModeFor('indexed', true)).toBe(PriceScaleMode.IndexedTo100);
  });
});

describe('labelTimeZone', () => {
  const exchange = {
    continuous: false,
    timeZone: 'America/New_York',
  } as unknown as BarCalendar;
  const crypto = {continuous: true, timeZone: 'UTC'} as unknown as BarCalendar;

  it('keeps exchange time, or UTC, without a user zone', () => {
    expect(labelTimeZone('5m', exchange, undefined)).toBe('America/New_York');
    expect(labelTimeZone('5m', crypto, undefined)).toBeNull();
  });

  it('follows the user zone on intraday bars', () => {
    expect(labelTimeZone('5m', crypto, 'Asia/Kolkata')).toBe('Asia/Kolkata');
    expect(labelTimeZone('1h', exchange, 'UTC')).toBe('UTC');
    expect(labelTimeZone('1m', crypto, 'UTC')).toBeNull();
  });

  it('keeps the exchange date on daily and longer bars', () => {
    expect(labelTimeZone('1d', exchange, 'Asia/Tokyo')).toBe(
      'America/New_York'
    );
    expect(labelTimeZone('1w', crypto, 'Asia/Tokyo')).toBeNull();
  });
});

describe('barRises', () => {
  it('compares with the open, or with the previous close', () => {
    const previous = bar(10, 12);
    const today = bar(11.5, 11.8);
    expect(barRises(today, previous, false)).toBe(true);
    expect(barRises(today, previous, true)).toBe(false);
    expect(barRises(today, null, true)).toBe(true);
  });
});
