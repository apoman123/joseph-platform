/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests for the Multi Report transforms: the unit
 * formatters (fraction versus percent versus raw float), the pooled
 * equity series filter, the capped correlation grid and its cell
 * colours, the leaderboard labels, the bar widths and the per-symbol
 * sort with nulls last.
 */

import {buildDemoMultiBundle} from '@joseph/mock-provider';
import type {MultiPerSymbolRow} from '@joseph/contracts';
import {describe, expect, it} from 'vitest';
import {
  barWidth,
  correlationColor,
  correlationGrid,
  fixed,
  fraction,
  metricLabel,
  metricValue,
  MISSING_TEXT,
  percent,
  pnlTone,
  pooledEquitySeries,
  sortPerSymbol,
} from './multi-report-model';

/**
 * Builds the DEMO bundle over three instruments.
 * @return The synthetic bundle.
 */
function threeInstrumentBundle() {
  return buildDemoMultiBundle({
    instrumentIds: [
      'mock:perp:BTCUSD',
      'mock:perp:ETHUSD',
      'mock:perp:SOLUSD',
    ],
    scriptId: 'builtin:ema-trend-long',
    tf: '1h',
    fromMs: 0,
    toMs: 86_400_000,
    accountCurrency: 'USD',
  });
}

describe('unit formatters', () => {
  it('renders null metrics as the em dash', () => {
    expect(fixed(null, 2)).toBe(MISSING_TEXT);
    expect(fraction(null)).toBe(MISSING_TEXT);
    expect(percent(null)).toBe(MISSING_TEXT);
  });

  it('formats fixed-point, fraction and percent values', () => {
    expect(fixed(1.5, 2)).toBe('1.50');
    expect(fixed(1234.5, 2)).toBe('1,234.50');
    expect(fraction(0.75)).toBe('75.0%');
    expect(fraction(0.15, 0)).toBe('15%');
    expect(percent(-0.5)).toBe('-0.50%');
  });
});

describe('pooledEquitySeries', () => {
  it('keeps only the finite numeric pairs, in bundle order', () => {
    const series = pooledEquitySeries({
      points: [
        [0, 100],
        [1, 200],
        ['x', 3],
        [2, Number.NaN],
      ],
      truncated: false,
    });
    expect(series).toEqual([
      [0, 100],
      [1, 200],
    ]);
  });
});

describe('correlationGrid', () => {
  it('caps the matrix at the 100-label budget', () => {
    const labels: string[] = [];
    for (let index = 0; index < 120; index += 1) {
      labels.push(`i${index}`);
    }
    const grid = correlationGrid({
      labels,
      matrix: labels.map(() => labels.map(() => 1)),
      average_pairwise: null,
      diversification_score: null,
    });
    expect(grid.capped).toBe(true);
    expect(grid.total).toBe(120);
    expect(grid.labels).toHaveLength(100);
    expect(grid.matrix).toHaveLength(100);
    expect(grid.matrix[0]?.[0]).toBe(1);
  });

  it('keeps missing cells as null', () => {
    const grid = correlationGrid({
      labels: ['a', 'b'],
      matrix: [
        [1, null],
        [Number.NaN, 1],
      ],
      average_pairwise: null,
      diversification_score: null,
    });
    expect(grid.capped).toBe(false);
    expect(grid.matrix).toEqual([
      [1, null],
      [null, 1],
    ]);
  });
});

describe('correlationColor', () => {
  it('mixes the loss token below zero and the profit token above', () => {
    expect(correlationColor(null)).toBeUndefined();
    expect(correlationColor(0.5)).toContain('var(--bid)');
    expect(correlationColor(-0.5)).toContain('var(--ask)');
  });
});

describe('leaderboard helpers', () => {
  it('labels the contract metrics and passes unknown ones through', () => {
    expect(metricLabel('net_pnl')).toBe('Net P&L');
    expect(metricLabel('max_drawdown')).toBe('Max drawdown');
    expect(metricLabel('custom')).toBe('custom');
  });

  it('formats the drawdown metric as a fraction and the rest as floats', () => {
    expect(metricValue('max_drawdown', -0.5)).toBe('-50.0%');
    expect(metricValue('sharpe', 1.2345)).toBe('1.23');
    expect(metricValue('net_pnl', null)).toBe(MISSING_TEXT);
  });
});

describe('barWidth and pnlTone', () => {
  it('scales bar widths to the largest magnitude with a floor', () => {
    expect(barWidth(null, 10)).toBe(0);
    expect(barWidth(5, 0)).toBe(0);
    expect(barWidth(5, 10)).toBe(50);
    expect(barWidth(0.001, 10)).toBe(2);
  });

  it('tones P&L values by sign', () => {
    expect(pnlTone(2)).toBe('j-pos');
    expect(pnlTone(-2)).toBe('j-neg');
    expect(pnlTone(0)).toBe('');
    expect(pnlTone(null)).toBe('');
  });
});

describe('sortPerSymbol', () => {
  it('sorts a numeric column with null metrics last in both directions', () => {
    const bundle = threeInstrumentBundle();
    const values = [10, null, 5];
    const rows: MultiPerSymbolRow[] = bundle.per_symbol.map((row, index) => ({
      ...row,
      net_pnl: values[index] ?? null,
    }));
    expect(sortPerSymbol(rows, 'net_pnl', 'desc').map(row => row.net_pnl)).toEqual([10, 5, null]);
    expect(sortPerSymbol(rows, 'net_pnl', 'asc').map(row => row.net_pnl)).toEqual([5, 10, null]);
  });
});