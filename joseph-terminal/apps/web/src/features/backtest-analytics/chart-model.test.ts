/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests for the pure chart geometry: scales, tick
 * generation, polyline and area paths, hover hit-testing and the label
 * helpers behind the backtest analytics charts.
 */

import {describe, expect, it} from 'vitest';
import {
  areaPath,
  dateLabel,
  logAllowed,
  monthKey,
  nearestIndex,
  polyline,
  ticks,
  valueExtent,
  xAt,
  yScale,
} from './chart-model';

/** A tiny deterministic series. */
const SERIES = [
  [0, 100] as const,
  [1, 120] as const,
  [2, 90] as const,
  [3, 140] as const,
];

describe('valueExtent', () => {
  it('spans the min and max of the series', () => {
    expect(valueExtent(SERIES, false)).toEqual({min: 90, max: 140});
  });

  it('skips non-positive values on a log scale', () => {
    const mixed = [
      [0, -5],
      [1, 10],
      [2, 40],
    ] as const;
    expect(valueExtent(mixed, true)).toEqual({min: 10, max: 40});
  });

  it('falls back to a unit extent for an empty series', () => {
    expect(valueExtent([], false)).toEqual({min: 0, max: 1});
  });
});

describe('yScale', () => {
  it('maps the maximum to the top and the minimum to the bottom', () => {
    const toY = yScale(0, 100, 200, false);
    expect(toY(0)).toBe(200);
    expect(toY(100)).toBe(0);
    expect(toY(50)).toBe(100);
  });

  it('maps on log10 when asked', () => {
    const toY = yScale(1, 100, 200, true);
    expect(toY(1)).toBe(200);
    expect(toY(100)).toBe(0);
    expect(toY(10)).toBe(100);
  });

  it('expands a degenerate extent instead of dividing by zero', () => {
    const toY = yScale(50, 50, 100, false);
    expect(Number.isFinite(toY(50))).toBe(true);
  });
});

describe('logAllowed', () => {
  it('is true when every finite value is positive', () => {
    expect(logAllowed([SERIES])).toBe(true);
  });

  it('is false when any series holds a zero or negative', () => {
    expect(logAllowed([SERIES, [[0, 0]] as const])).toBe(false);
  });

  it('ignores non-finite values', () => {
    expect(logAllowed([[[0, Number.NaN]] as const])).toBe(true);
  });
});

describe('xAt', () => {
  it('spreads indices evenly across the width', () => {
    expect(xAt(0, 4, 100)).toBe(0);
    expect(xAt(3, 4, 100)).toBe(100);
    expect(xAt(1, 4, 100)).toBeCloseTo(33.33, 1);
  });

  it('centers a single point', () => {
    expect(xAt(0, 1, 100)).toBe(50);
  });
});

describe('polyline', () => {
  it('builds a points attribute with one pair per sample', () => {
    const points = polyline(SERIES, 300, value => 300 - value);
    expect(points.split(' ')).toHaveLength(4);
    expect(points.startsWith('0.00,200.00')).toBe(true);
    expect(points.endsWith('300.00,160.00')).toBe(true);
  });

  it('is empty for an empty series', () => {
    expect(polyline([], 300, value => value)).toBe('');
  });
});

describe('areaPath', () => {
  it('closes the path at the baseline', () => {
    const path = areaPath(SERIES, 300, value => 200 - value, 0);
    expect(path.startsWith('M0.00,100.00')).toBe(true);
    expect(path.endsWith('L300.00,200.00 Z')).toBe(true);
  });

  it('is empty for an empty series', () => {
    expect(areaPath([], 300, value => value, 0)).toBe('');
  });
});

describe('nearestIndex', () => {
  it('clamps the hover ratio to the series', () => {
    expect(nearestIndex(SERIES, 0)).toBe(0);
    expect(nearestIndex(SERIES, 1)).toBe(3);
    expect(nearestIndex(SERIES, -2)).toBe(0);
    expect(nearestIndex(SERIES, 5)).toBe(3);
  });

  it('picks the nearest sample mid-series', () => {
    expect(nearestIndex(SERIES, 0.5)).toBe(2);
  });

  it('is safe on an empty series', () => {
    expect(nearestIndex([], 0.5)).toBe(0);
  });
});

describe('ticks', () => {
  it('produces round steps inside the extent', () => {
    const result = ticks(0, 100, 5);
    expect(result.length).toBeGreaterThan(1);
    expect(result.every(value => value >= 0 && value <= 100)).toBe(true);
  });

  it('is empty for a degenerate extent', () => {
    expect(ticks(50, 50, 5)).toEqual([]);
    expect(ticks(100, 0, 5)).toEqual([]);
  });
});

describe('dateLabel', () => {
  it('renders a UTC date', () => {
    expect(dateLabel(Date.UTC(2024, 0, 2))).toBe('2024-01-02');
  });

  it('is empty for a non-finite timestamp', () => {
    expect(dateLabel(Number.NaN)).toBe('');
  });
});

describe('monthKey', () => {
  it('renders the UTC year-month', () => {
    expect(monthKey(Date.UTC(2024, 6, 15))).toBe('2024-07');
  });

  it('is null for a non-finite timestamp', () => {
    expect(monthKey(Number.NaN)).toBeNull();
  });
});
