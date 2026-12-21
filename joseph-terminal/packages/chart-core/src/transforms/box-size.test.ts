/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests for the automatic box size: the pinned OpenTern
 * ATR fallback, the Wilder smoothing and the short-history and
 * unusable-price guards.
 */

import {describe, expect, it} from 'vitest';
import type {ChartBar} from '../chart-port';
import {autoBoxSize} from './box-size';

/**
 * Builds a final one-minute bar.
 * @param index Minute index; the bar starts `index` minutes after the epoch.
 * @param open Opening price.
 * @param high Highest price.
 * @param low Lowest price.
 * @param close Closing price.
 * @return Bar.
 */
function bar(
  index: number,
  open: number,
  high: number,
  low: number,
  close: number
): ChartBar {
  return {
    timeMs: index * 60_000,
    open,
    high,
    low,
    close,
    volume: 1,
    final: true,
  };
}

describe('autoBoxSize', () => {
  it('falls back to a percent of the last close on flat prices', () => {
    // OpenTern's atr_matches_rma_of_true_range: flat closes leave no true
    // range, so one percent of the last close stands in.
    const bars: ChartBar[] = [];
    for (let index = 0; index < 30; index += 1) {
      bars.push(bar(index, 1, 1, 1, 1));
    }
    expect(autoBoxSize(bars)).toBe(0.01);
  });

  it('returns the true range when every bar moves the same', () => {
    // Every bar spans two price units around a constant close: the true
    // range never changes, so the smoothed value is that range.
    const bars: ChartBar[] = [];
    for (let index = 0; index < 30; index += 1) {
      bars.push(bar(index, 100, 101, 99, 100));
    }
    expect(autoBoxSize(bars)).toBeCloseTo(2, 9);
  });

  it('smooths toward larger true ranges after the seed', () => {
    // Fourteen bars of range two seed the mean; the rest span four, so
    // the value moves between the seed and the new range.
    const bars: ChartBar[] = [];
    for (let index = 0; index < 30; index += 1) {
      bars.push(
        index < 14
          ? bar(index, 100, 101, 99, 100)
          : bar(index, 100, 102, 98, 100)
      );
    }
    const box = autoBoxSize(bars);
    expect(box).toBeGreaterThan(2);
    expect(box).toBeLessThan(4);
  });

  it('falls back for a history too short to smooth', () => {
    // Fourteen flat bars leave no true range: one percent of the last
    // close (100) stands in.
    const bars: ChartBar[] = [];
    for (let index = 0; index < 14; index += 1) {
      bars.push(bar(index, 100, 100, 100, 100));
    }
    expect(autoBoxSize(bars)).toBeCloseTo(1, 9);
  });

  it('returns one when there are no bars', () => {
    expect(autoBoxSize([])).toBe(1);
  });

  it('falls back to the floor when the smoothing is unusable', () => {
    // Flat closes seed the mean at zero and an unusable close keeps the
    // smoothing at zero; one percent of an unusable close is not usable
    // either, so the floor stands in.
    const bars: ChartBar[] = [];
    for (let index = 0; index < 15; index += 1) {
      bars.push(
        index === 14
          ? bar(index, 50, 50, 50, Number.NaN)
          : bar(index, 50, 50, 50, 50)
      );
    }
    expect(autoBoxSize(bars)).toBe(1e-9);
  });
});
