/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the equity chart transforms: units, scales,
 * zoom, pointer mapping and range statistics.
 */

import type {BacktestEquityPoint, BacktestReport} from '@joseph/contracts';
import {demoProps, runDemoStrategy} from '@joseph/mock-provider';
import {describe, expect, it} from 'vitest';
import {
  equitySeries,
  fitScale,
  indexAtX,
  indexToX,
  logAllowed,
  periodBands,
  rangeStats,
  scaleTicks,
  tradesClosedAt,
  valueToY,
  wheelZoom,
  worstDrawdown,
  zoomRange,
} from './equity-model';

const DAY = 86_400_000;

/**
 * Builds a report whose equity walks 1000, 1100, 990, 1050, 1200.
 * @return Report.
 */
function report(): BacktestReport {
  const base = runDemoStrategy(
    [100, 101, 102, 103, 104].map((close, day) => ({
      time_ms: day * DAY,
      open: close,
      high: close,
      low: close,
      close,
    })),
    demoProps({initial_capital: 1000}, 0.01),
    i => (i === 0 ? [{action: 'long', id: 'L'}] : []),
    {symbol: 'T', timeframe: '1d', inputs: []}
  ).report;
  let peak = 0;
  const equity: BacktestEquityPoint[] = [1000, 1100, 990, 1050, 1200].map(
    (value, i) => {
      peak = Math.max(peak, value);
      return {
        time_ms: i * DAY,
        equity: value,
        // The fixture curve carries no commissions: gross equals equity.
        gross_equity: value,
        equity_lo: value,
        equity_hi: value,
        drawdown: peak - value,
        drawdown_pct: ((peak - value) / peak) * 100,
        buy_hold_equity: 1000 + i * 10,
        position: 0,
      };
    }
  );
  return {
    ...base,
    initial_capital: 1000,
    equity,
    trades: base.trades.map(trade => ({...trade, exit_time_ms: 3 * DAY})),
  };
}

describe('equitySeries', () => {
  it('gives money or percent of initial capital', () => {
    const r = report();
    const money = equitySeries(r, 'absolute');
    expect(money.equity).toEqual([1000, 1100, 990, 1050, 1200]);
    expect(money.drawdown).toEqual([-0, -0, -110, -50, -0]);
    const pct = equitySeries(r, 'percent');
    expect(pct.equity.map(v => Math.round(v * 10) / 10)).toEqual([
      0, 10, -1, 5, 20,
    ]);
    expect(pct.buyHold[4]).toBeCloseTo(4);
    expect(pct.drawdown[2]).toBeCloseTo(-10);
  });
});

describe('scales', () => {
  it('maps linear values with padding', () => {
    const scale = fitScale([0, 100], false, 'absolute');
    expect(scale).toEqual({min: -5, max: 105, log: false, unit: 'absolute'});
    expect(valueToY(-5, scale, 200)).toBe(200);
    expect(valueToY(105, scale, 200)).toBe(0);
    expect(scaleTicks(scale, 2)).toEqual([-5, 50, 105]);
  });

  it('maps log values and refuses non-positive ones', () => {
    const scale = fitScale([100, 10_000], true, 'absolute');
    expect(scale.log).toBe(true);
    expect(valueToY(1000, scale, 200)).toBeCloseTo(100);
    expect(logAllowed([100, -1], 'absolute')).toBe(false);
    expect(fitScale([100, -1], true, 'absolute').log).toBe(false);
    // Percent on a log scale works on the growth factor.
    expect(logAllowed([-50, 300], 'percent')).toBe(true);
    expect(logAllowed([-100], 'percent')).toBe(false);
    const pct = fitScale([0, 300], true, 'percent');
    expect(valueToY(100, pct, 100)).toBeCloseTo(50);
    expect(scaleTicks(pct, 2)[1]).toBeCloseTo(100);
  });

  it('widens flat data', () => {
    const scale = fitScale([50, 50], false, 'absolute');
    expect(scale.min).toBeLessThan(50);
    expect(scale.max).toBeGreaterThan(50);
    expect(fitScale([], false, 'absolute')).toMatchObject({min: 0, max: 1});
  });
});

describe('zoom and pointer', () => {
  it('orders, clamps and widens drag ranges', () => {
    expect(zoomRange(7, 2, 10)).toEqual({start: 2, end: 7});
    expect(zoomRange(-3, 20, 10)).toEqual({start: 0, end: 9});
    expect(zoomRange(4, 4, 10)).toEqual({start: 4, end: 5});
    expect(zoomRange(9, 9, 10)).toEqual({start: 8, end: 9});
    expect(zoomRange(0, 1, 1)).toBeNull();
  });

  it('zooms with the wheel around the pointer', () => {
    const zoomed = wheelZoom({start: 0, end: 99}, 50, 0.5, 100);
    expect(zoomed).not.toBeNull();
    expect(zoomed?.start).toBeLessThanOrEqual(50);
    expect(zoomed?.end).toBeGreaterThanOrEqual(50);
    expect((zoomed?.end ?? 0) - (zoomed?.start ?? 0)).toBeLessThan(60);
    expect(wheelZoom({start: 10, end: 20}, 15, 20, 100)).toBeNull();
  });

  it('maps x positions to bars and back', () => {
    const range = {start: 10, end: 20};
    expect(indexAtX(0, 1000, range)).toBe(10);
    expect(indexAtX(1000, 1000, range)).toBe(20);
    expect(indexAtX(520, 1000, range)).toBe(15);
    expect(indexAtX(-50, 1000, range)).toBe(10);
    expect(indexToX(15, 1000, range)).toBe(500);
  });
});

describe('range statistics', () => {
  it('reports the P&L, drawdown and trades of a range', () => {
    const r = report();
    const stats = rangeStats(r, {start: 1, end: 3});
    expect(stats).toMatchObject({
      fromMs: DAY,
      toMs: 3 * DAY,
      pnl: -50,
      maxDrawdown: 110,
      trades: 1,
    });
    expect(stats?.maxDrawdownPct).toBeCloseTo(10);
    expect(rangeStats(r, {start: 0, end: 1})?.trades).toBe(0);
    expect(rangeStats(r, {start: 7, end: 9})).toBeNull();
  });

  it('finds the trades closed on a bar and the worst drawdown', () => {
    const r = report();
    expect(tradesClosedAt(r.trades, 3 * DAY)).toHaveLength(1);
    expect(tradesClosedAt(r.trades, DAY)).toHaveLength(0);
    expect(worstDrawdown(r)).toEqual({start: 1, end: 2});
  });
});

describe('period bands', () => {
  it('shades the equity curve between its period extremes', () => {
    const sample = report();
    const bands = periodBands(sample);
    expect(bands.length).toBe(sample.periods.length);
    const last = sample.equity.length - 1;
    for (const band of bands) {
      expect(band.start).toBeGreaterThanOrEqual(0);
      expect(band.end).toBeLessThanOrEqual(last);
      expect(band.end).toBeGreaterThanOrEqual(band.start);
    }
  });
});
