/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests of the Renko brick transform: parity with the
 * Rust builder's hand-worked series, edge cases (insufficient bars, time
 * gaps, flat and tie bars, reversal boundaries), stamp and volume rules,
 * and brick size validation.
 */

import {type ChartBar} from '@joseph/chart-core';
import {describe, expect, it} from 'vitest';
import {
  MAX_BRICK_SIZE,
  autoRenkoBrickSize,
  isValidRenkoBrickSize,
  toRenkoBricks,
} from './renko';

/**
 * Builds raw bars from closes the way the Rust parity fixture does: each
 * bar opens at the previous close with its high and low spanning the two.
 * @param closes Closing prices, oldest first.
 * @return Raw bars with unit volume.
 */
function closesToBars(closes: number[]): ChartBar[] {
  let previous = closes[0] ?? 0;
  return closes.map((close, index) => {
    const bar: ChartBar = {
      timeMs: index * 60_000,
      open: previous,
      high: Math.max(previous, close),
      low: Math.min(previous, close),
      close,
      volume: 1,
      final: true,
    };
    previous = close;
    return bar;
  });
}

/**
 * Builds one raw bar.
 * @param overrides Bar fields.
 * @return Raw bar.
 */
function bar(overrides: Partial<ChartBar>): ChartBar {
  return {
    timeMs: 0,
    open: 10,
    high: 10,
    low: 10,
    close: 10,
    volume: 1,
    final: true,
    ...overrides,
  };
}

/**
 * Returns the (open, close) pairs of bricks, as the Rust tests compare.
 * @param bricks Bricks.
 * @return Pairs.
 */
function pairs(bricks: ChartBar[]): Array<[number, number]> {
  return bricks.map(item => [item.open, item.close]);
}

describe('toRenkoBricks', () => {
  it('matches the Rust builder on its parity series', () => {
    // crates/pine/src/natives/chart_bars.rs `renko_bricks`, size 1.
    const bricks = toRenkoBricks(
      closesToBars([10, 11, 13.5, 12.5, 11, 10.9]),
      1
    );
    expect(pairs(bricks)).toEqual([
      [10, 11],
      [11, 12],
      [12, 13],
      [12, 11],
    ]);
  });

  it('draws bricks without wicks: high and low are the body edges', () => {
    const bricks = toRenkoBricks(
      closesToBars([10, 11, 13.5, 12.5, 11, 10.9]),
      1
    );
    for (const brick of bricks) {
      expect(brick.high).toBe(Math.max(brick.open, brick.close));
      expect(brick.low).toBe(Math.min(brick.open, brick.close));
    }
  });

  it('returns nothing for empty, single or too-small input', () => {
    expect(toRenkoBricks([], 1)).toEqual([]);
    expect(toRenkoBricks([bar({})], 1)).toEqual([]);
    // The whole range stays inside one box.
    expect(toRenkoBricks(closesToBars([10, 10.5]), 1)).toEqual([]);
    expect(toRenkoBricks(closesToBars([10, 12]), 5)).toEqual([]);
  });

  it('returns nothing for flat or tie bars', () => {
    expect(toRenkoBricks(closesToBars([10, 10, 10, 10]), 1)).toEqual([]);
    const tie = bar({timeMs: 0, open: 10, high: 10, low: 10, close: 10});
    expect(toRenkoBricks([tie, tie], 1)).toEqual([]);
  });

  it('forms a brick when price reaches the box edge, within tolerance', () => {
    // Exactly one box up.
    expect(pairs(toRenkoBricks(closesToBars([10, 11]), 1))).toEqual([[10, 11]]);
    // A hair below the edge still counts (the transform's EPS rule).
    expect(pairs(toRenkoBricks(closesToBars([10, 10.9999999999]), 1))).toEqual([
      [10, 11],
    ]);
    // Clearly below the edge does not.
    expect(toRenkoBricks(closesToBars([10, 10.999999]), 1)).toEqual([]);
  });

  it('reverses only after two boxes from the last close', () => {
    // One box down (to 10) forms nothing; two boxes (to 9) reverse.
    expect(pairs(toRenkoBricks(closesToBars([10, 11, 10]), 1))).toEqual([
      [10, 11],
    ]);
    expect(pairs(toRenkoBricks(closesToBars([10, 11, 10, 9]), 1))).toEqual([
      [10, 11],
      [10, 9],
    ]);
  });

  it('anchors the grid on the first price walked', () => {
    // First price 10.7 anchors at 10, so the rise bricks 10 -> 11.
    const bricks = toRenkoBricks(
      [
        bar({open: 10.7, high: 10.7, low: 10.7, close: 10.7}),
        bar({timeMs: 60_000, open: 10.7, high: 11.2, low: 10.7, close: 11.2}),
      ],
      1
    );
    expect(pairs(bricks)).toEqual([[10, 11]]);
  });

  it('walks intra-bar extremes, so wicks form bricks', () => {
    // A rising bar whose high spikes two boxes up bricks both steps even
    // though its close is only half a box up (the Rust "ohlc" source mode).
    const bricks = toRenkoBricks(
      [bar({open: 10, high: 12, low: 10, close: 10.5})],
      1
    );
    expect(pairs(bricks)).toEqual([
      [10, 11],
      [11, 12],
    ]);
  });

  it('keeps stamps strictly increasing and unique within one bar', () => {
    // One bar spanning five boxes finishes five bricks; the renderer
    // deduplicates by timeMs, so every stamp must differ.
    const bricks = toRenkoBricks(
      [bar({timeMs: 5_000, open: 10, high: 15, low: 10, close: 15})],
      1
    );
    expect(bricks).toHaveLength(5);
    expect(bricks.map(item => item.timeMs)).toEqual([
      5_000, 6_000, 7_000, 8_000, 9_000,
    ]);
    const stamps = bricks.map(item => item.timeMs);
    expect(new Set(stamps).size).toBe(stamps.length);
  });

  it('spans time gaps without inventing bars', () => {
    // Bricks are price-driven: a one-day gap keeps the source stamps.
    const bricks = toRenkoBricks(
      [
        bar({timeMs: 0}),
        bar({timeMs: 86_400_000, open: 10, high: 13, low: 10, close: 13}),
      ],
      1
    );
    expect(pairs(bricks)).toEqual([
      [10, 11],
      [11, 12],
      [12, 13],
    ]);
    expect(bricks.map(item => item.timeMs)).toEqual([
      86_400_000, 86_401_000, 86_402_000,
    ]);
  });

  it('gives the volume since the previous brick to the first brick', () => {
    const bricks = toRenkoBricks(
      [
        bar({volume: 5}),
        bar({
          timeMs: 60_000,
          open: 10,
          high: 11,
          low: 10,
          close: 11,
          volume: 0,
        }),
        bar({timeMs: 120_000, volume: 0}),
        bar({
          timeMs: 180_000,
          open: 11,
          high: 12,
          low: 11,
          close: 12,
          volume: 7,
        }),
      ],
      1
    );
    expect(bricks.map(item => item.volume)).toEqual([5, 7]);
  });

  it('gives later bricks of one bar no volume', () => {
    const bricks = toRenkoBricks(
      [
        bar({volume: 3}),
        bar({
          timeMs: 60_000,
          open: 10,
          high: 12,
          low: 10,
          close: 12,
          volume: 4,
        }),
      ],
      1
    );
    expect(bricks.map(item => item.volume)).toEqual([7, 0]);
  });

  it('marks bricks provisional while their source bar is open', () => {
    const bricks = toRenkoBricks(
      [
        bar({open: 10, high: 11, low: 10, close: 11, final: false}),
        bar({
          timeMs: 60_000,
          open: 11,
          high: 12,
          low: 11,
          close: 12,
          final: true,
        }),
      ],
      1
    );
    expect(bricks.map(item => item.final)).toEqual([false, true]);
  });

  it('skips non-finite prices but keeps their volume', () => {
    const bricks = toRenkoBricks(
      [
        bar({high: Number.NaN, volume: 4}),
        bar({
          timeMs: 60_000,
          open: 10,
          high: 11,
          low: 10,
          close: 11,
          volume: 0,
        }),
      ],
      1
    );
    expect(pairs(bricks)).toEqual([[10, 11]]);
    expect(bricks[0]?.volume).toBe(4);
  });

  it('rejects unusable brick sizes', () => {
    for (const size of [
      0,
      -1,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      MAX_BRICK_SIZE + 1,
    ]) {
      expect(() => toRenkoBricks([], size)).toThrow(RangeError);
    }
    // Fractional sizes are valid.
    expect(() => toRenkoBricks([], 0.5)).not.toThrow();
  });
});

describe('isValidRenkoBrickSize', () => {
  it('accepts finite sizes above zero within the contract maximum', () => {
    for (const size of [0.5, 1, 2.5, MAX_BRICK_SIZE]) {
      expect(isValidRenkoBrickSize(size)).toBe(true);
    }
  });

  it('rejects everything else', () => {
    for (const value of [
      0,
      -1,
      Number.NaN,
      Number.POSITIVE_INFINITY,
      MAX_BRICK_SIZE + 1,
      null,
      undefined,
      '5',
      {},
      [],
    ]) {
      expect(isValidRenkoBrickSize(value)).toBe(false);
    }
  });
});

describe('autoRenkoBrickSize', () => {
  /**
   * Builds bars whose true range is exactly `range` around a close of 10.
   * @param count Number of bars.
   * @param range True range of every bar.
   * @return Raw bars.
   */
  function trBars(count: number, range: number): ChartBar[] {
    return Array.from({length: count}, (_, index) =>
      bar({
        timeMs: index * 60_000,
        open: 10,
        high: 10 + range / 2,
        low: 10 - range / 2,
        close: 10,
      })
    );
  }

  it('falls back to 1 without measurable movement', () => {
    expect(autoRenkoBrickSize([])).toBe(1);
    expect(autoRenkoBrickSize(trBars(3, 0))).toBe(1);
    expect(autoRenkoBrickSize([bar({high: Number.NaN})])).toBe(1);
  });

  it('rounds the mean true range to the nearest nice step', () => {
    expect(autoRenkoBrickSize(trBars(3, 3))).toBe(2);
    expect(autoRenkoBrickSize(trBars(3, 7))).toBe(5);
    expect(autoRenkoBrickSize(trBars(3, 12))).toBe(10);
    expect(autoRenkoBrickSize(trBars(3, 0.5))).toBe(0.5);
  });
});
