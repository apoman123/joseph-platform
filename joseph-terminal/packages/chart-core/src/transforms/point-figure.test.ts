/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests for the Point & Figure transform: the pinned
 * OpenTern test vector, the renderer adaptations (stamps, finality,
 * volume), the reversal clamp and the unusable-input guards.
 */

import {describe, expect, it} from 'vitest';
import type {ChartBar} from '../chart-port';
import {DEFAULT_PNF_REVERSAL, toPointFigureColumns} from './point-figure';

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

describe('toPointFigureColumns', () => {
  it('builds X and O columns around the reversal amount', () => {
    // OpenTern's point_figure_columns vector: X up to 104; 100.5 →
    // ceil 101 ≤ 104-3: O column 103..101; 99 extends it to 99; 103 ≥
    // 99+3: X column 100..103.
    const bars = [100, 104, 103, 100.5, 99, 103].map((close, index) =>
      closeBar(index, close)
    );
    const columns = toPointFigureColumns(bars, 1, DEFAULT_PNF_REVERSAL);
    expect(columns).toHaveLength(3);
    expect(pairs(columns)).toEqual([
      [100, 104],
      [103, 99],
      [100, 103],
    ]);
  });

  it('holds the column stamp and sums the volume that extends it', () => {
    const bars = [100, 104, 105, 106].map((close, index) =>
      closeBar(index, close)
    );
    const columns = toPointFigureColumns(bars, 1, DEFAULT_PNF_REVERSAL);
    // The X column forms on the second bar and extends on the others: it
    // keeps the forming bar's stamp and sums the volume after it.
    expect(columns).toHaveLength(1);
    expect(columns[0]?.timeMs).toBe(60_000);
    expect(columns[0]?.close).toBe(106);
    expect(columns[0]?.volume).toBe(3);
  });

  it('opens O columns at their top box', () => {
    const bars = [100, 96, 95, 94].map((close, index) =>
      closeBar(index, close)
    );
    // The O column forms below the first close's box and extends while
    // closes keep setting lower bottoms: open at the top box, close at
    // the lowest one.
    const columns = toPointFigureColumns(bars, 1, DEFAULT_PNF_REVERSAL);
    expect(pairs(columns)).toEqual([[100, 94]]);
  });

  it('counts a reversal amount below one as one', () => {
    const bars = [100, 102, 100].map((close, index) => closeBar(index, close));
    // With one box, the ceil close one box below the X top reverses into
    // O; with three, the close stays inside the reversal amount.
    expect(pairs(toPointFigureColumns(bars, 1, 0))).toEqual([
      [100, 102],
      [101, 100],
    ]);
    expect(pairs(toPointFigureColumns(bars, 1, DEFAULT_PNF_REVERSAL))).toEqual([
      [100, 102],
    ]);
  });

  it('marks a column provisional while the bar shaping it trades', () => {
    const bars = [
      closeBar(0, 100),
      {...closeBar(1, 104), final: false},
      {...closeBar(2, 105), final: false},
    ];
    const columns = toPointFigureColumns(bars, 1, DEFAULT_PNF_REVERSAL);
    // The forming bar pushes the column and a trading bar extends it:
    // the column stays provisional.
    expect(columns).toHaveLength(1);
    expect(columns[0]?.final).toBe(false);
  });

  it('keeps finality when a trading bar only adds volume', () => {
    const bars = [
      closeBar(0, 100),
      closeBar(1, 104),
      {...closeBar(2, 104.5), final: false},
    ];
    const columns = toPointFigureColumns(bars, 1, DEFAULT_PNF_REVERSAL);
    // The trading bar changes nothing: the column's finality is unchanged.
    expect(columns[0]?.final).toBe(true);
    expect(columns[0]?.volume).toBe(2);
  });

  it('skips a bar without a usable close but keeps its volume', () => {
    const bars = [
      closeBar(0, 100),
      closeBar(1, 104),
      {...closeBar(2, 105), close: Number.NaN},
      closeBar(3, 105.5),
    ];
    const columns = toPointFigureColumns(bars, 1, DEFAULT_PNF_REVERSAL);
    // The unusable bar adds its volume; the next bar extends the column
    // to the box its close reaches — the column stays on the grid.
    expect(columns).toHaveLength(1);
    expect(columns[0]?.close).toBe(105);
    expect(columns[0]?.volume).toBe(3);
  });

  it('builds nothing for an unusable box size or no bars', () => {
    const bars = [100, 104].map((close, index) => closeBar(index, close));
    expect(toPointFigureColumns(bars, 0, DEFAULT_PNF_REVERSAL)).toEqual([]);
    expect(toPointFigureColumns(bars, -1, DEFAULT_PNF_REVERSAL)).toEqual([]);
    expect(
      toPointFigureColumns(bars, Number.NaN, DEFAULT_PNF_REVERSAL)
    ).toEqual([]);
    expect(toPointFigureColumns([], 1, DEFAULT_PNF_REVERSAL)).toEqual([]);
  });
});
