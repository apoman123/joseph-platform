/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the execution marks: merging reversals, labels,
 * colours, the replay cursor and painting.
 */

import type {CoordinateTransform} from '@joseph/chart-core';
import type {BacktestFill} from '@joseph/contracts';
import {describe, expect, it, vi} from 'vitest';
import {
  buildMarks,
  formatMarkQty,
  markColor,
  markLabel,
  marksLayer,
} from './execution-marks';
import {DEFAULT_MARKS} from './strategy-properties';

/** A long entry, a reversal into a short, and its exit. */
const FILLS: BacktestFill[] = [
  {bar: 1, time_ms: 100, price: 10, qty: 1, id: 'L', comment: '', exit: false},
  {
    bar: 3,
    time_ms: 300,
    price: 12,
    qty: -1,
    id: 'S',
    comment: 'Flip',
    exit: true,
  },
  {
    bar: 3,
    time_ms: 300,
    price: 12,
    qty: -2,
    id: 'S',
    comment: 'Go short',
    exit: false,
    reversal_close: 1,
  },
  {bar: 5, time_ms: 500, price: 11, qty: 2, id: 'X', comment: '', exit: true},
];

describe('buildMarks', () => {
  it('merges a reversal into one arrow with its total quantity', () => {
    const marks = buildMarks(FILLS);
    expect(marks).toEqual([
      {
        timeMs: 100,
        price: 10,
        buy: true,
        kind: 'entry',
        qty: 1,
        signals: ['L'],
      },
      {
        timeMs: 300,
        price: 12,
        buy: false,
        kind: 'reversal',
        qty: -3,
        signals: ['Flip', 'Go short'],
      },
      {timeMs: 500, price: 11, buy: true, kind: 'exit', qty: 2, signals: ['X']},
    ]);
  });

  it('leaves out fills at or after the replay cursor', () => {
    expect(buildMarks(FILLS, 300).map(mark => mark.timeMs)).toEqual([100]);
  });
});

describe('labels and colours', () => {
  const [entry, reversal, exit] = buildMarks(FILLS);

  it('labels signals and signed quantities as the style says', () => {
    expect(formatMarkQty(1)).toBe('+1');
    expect(formatMarkQty(-0.25)).toBe('−0.25');
    if (!reversal) throw new Error('missing reversal');
    expect(markLabel(reversal, DEFAULT_MARKS)).toEqual([
      'Flip',
      'Go short',
      '−3',
    ]);
    expect(
      markLabel(reversal, {...DEFAULT_MARKS, signal_labels: false})
    ).toEqual(['−3']);
    expect(markLabel(reversal, {...DEFAULT_MARKS, quantities: false})).toEqual([
      'Flip',
      'Go short',
    ]);
  });

  it('colours entries by side and exits with the exit colour', () => {
    if (!entry || !reversal || !exit) throw new Error('missing marks');
    expect(markColor(entry, DEFAULT_MARKS)).toBe(DEFAULT_MARKS.long_color);
    expect(markColor(reversal, DEFAULT_MARKS)).toBe(DEFAULT_MARKS.short_color);
    expect(markColor(exit, DEFAULT_MARKS)).toBe(DEFAULT_MARKS.exit_color);
  });
});

/**
 * Returns a canvas context double recording what is drawn.
 * @return Context and the recorded text calls.
 */
function fakeContext() {
  const text: Array<[string, number, number]> = [];
  const ctx = {
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    closePath: vi.fn(),
    stroke: vi.fn(),
    fill: vi.fn(),
    setLineDash: vi.fn(),
    fillText: (value: string, x: number, y: number) =>
      void text.push([value, x, y]),
  };
  // The double implements the members the painter calls.
  return {ctx: ctx as unknown as CanvasRenderingContext2D, text};
}

/** Transform placing time t at x = t and price p at y = 100 - p. */
const TRANSFORM: CoordinateTransform = {
  timeToX: t => t,
  priceToY: p => 100 - p,
  xToTime: x => x,
  yToPrice: y => 100 - y,
  width: 1000,
  height: 200,
};

describe('marksLayer', () => {
  it('draws buys below and sells above their price', () => {
    const {ctx, text} = fakeContext();
    const layer = marksLayer('marks', buildMarks(FILLS), DEFAULT_MARKS);
    expect(layer.zIndex).toBeGreaterThan(20);
    layer.draw(ctx, TRANSFORM);
    const [entryLabel] = text;
    expect(entryLabel?.[0]).toBe('L');
    // The buy at price 10 (y 90) is labelled below it.
    expect(entryLabel?.[2]).toBeGreaterThan(90);
    const sell = text.find(([value]) => value === '−3');
    // The sell at price 12 (y 88) is labelled above it.
    expect(sell?.[2]).toBeLessThan(88);
  });

  it('draws nothing with trades off', () => {
    const {ctx, text} = fakeContext();
    marksLayer('marks', buildMarks(FILLS), {
      ...DEFAULT_MARKS,
      trades: false,
    }).draw(ctx, TRANSFORM);
    expect(text).toEqual([]);
  });
});
