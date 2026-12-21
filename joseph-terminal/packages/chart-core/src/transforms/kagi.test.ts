/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests for the Kagi stroke transform: the pinned
 * OpenTern test vector, the renderer adaptations (stamps, finality,
 * volume) and the unusable-input guards.
 */

import {describe, expect, it} from 'vitest';
import type {ChartBar} from '../chart-port';
import {toKagiStrokes} from './kagi';

/**
 * Builds a final one-minute bar shaped like OpenTern's `closes` fixture:
 * every price equals the close and the volume is one.
 * @param index Minute index; the bar starts `index` minutes after the epoch.
 * @param close Closing price every price of the bar takes.
 * @return Bar.
 */
function closeBar(index: number, close: number): ChartBar {
  return {
    timeMs: index * 60_000,
    open: close,
    high: close,
    low: close,
    close,
    volume: 1,
    final: true,
  };
}

/**
 * Reduces bars to their open and close pairs.
 * @param bars Bars to reduce.
 * @return Pairs of open and close, in order.
 */
function pairs(bars: readonly ChartBar[]): Array<[number, number]> {
  return bars.map((bar): [number, number] => [bar.open, bar.close]);
}

describe('toKagiStrokes', () => {
  it('turns a stroke when price reverses by the threshold', () => {
    // OpenTern's kagi_turns_on_reversal vector.
    const bars = [100, 102, 105, 104, 101, 103].map((close, index) =>
      closeBar(index, close)
    );
    expect(pairs(toKagiStrokes(bars, 2))).toEqual([
      [100, 105],
      [105, 101],
      [101, 103],
    ]);
  });

  it('keeps the stroke still forming as the last bar', () => {
    // OpenTern keeps the forming stroke; the Rust builder would drop it.
    const bars = [100, 103].map((close, index) => closeBar(index, close));
    expect(pairs(toKagiStrokes(bars, 2))).toEqual([[100, 103]]);
  });

  it('sums the volume of the bars that shaped each stroke', () => {
    const bars = [100, 102, 105, 104, 101, 103].map((close, index) =>
      closeBar(index, close)
    );
    // The first stroke holds the pushing bar, the extension and the
    // inside-threshold bar; each new stroke holds only its own bar.
    expect(toKagiStrokes(bars, 2).map(stroke => stroke.volume)).toEqual([
      3, 1, 1,
    ]);
  });

  it('stamps strokes strictly increasing for the renderer', () => {
    // Two strokes finish within one second of each other: the second
    // stamp advances a second past the first.
    const bars = [
      closeBar(0, 100),
      {...closeBar(1, 102), timeMs: 400},
      {...closeBar(2, 100), timeMs: 600},
    ];
    const stamps = toKagiStrokes(bars, 2).map(stroke => stroke.timeMs);
    expect(stamps).toEqual([400, 1400]);
  });

  it('marks a stroke provisional while the bar shaping it trades', () => {
    const bars = [
      closeBar(0, 100),
      {...closeBar(1, 102), final: false},
      {...closeBar(2, 104), final: false},
    ];
    const strokes = toKagiStrokes(bars, 2);
    // The forming bar pushes the stroke and a trading bar extends it:
    // the stroke stays provisional.
    expect(strokes).toHaveLength(1);
    expect(strokes[0]?.final).toBe(false);
  });

  it('keeps finality when a trading bar only adds volume', () => {
    const bars = [
      closeBar(0, 100),
      closeBar(1, 102),
      {...closeBar(2, 101), final: false},
    ];
    const strokes = toKagiStrokes(bars, 2);
    // The trading bar stays inside the threshold: the stroke's prices are
    // unchanged and its finality is too.
    expect(strokes).toHaveLength(1);
    expect(strokes[0]?.final).toBe(true);
    expect(strokes[0]?.volume).toBe(2);
  });

  it('skips a bar without a usable close but keeps its volume', () => {
    const bars = [
      closeBar(0, 100),
      closeBar(1, 102),
      {...closeBar(2, 105), close: Number.NaN},
      closeBar(3, 104),
    ];
    const strokes = toKagiStrokes(bars, 2);
    expect(pairs(strokes)).toEqual([[100, 104]]);
    expect(strokes[0]?.volume).toBe(3);
  });

  it('builds nothing for an unusable threshold or no bars', () => {
    const bars = [100, 102, 105].map((close, index) => closeBar(index, close));
    expect(toKagiStrokes(bars, 0)).toEqual([]);
    expect(toKagiStrokes(bars, -1)).toEqual([]);
    expect(toKagiStrokes(bars, Number.NaN)).toEqual([]);
    expect(toKagiStrokes([], 2)).toEqual([]);
  });
});
