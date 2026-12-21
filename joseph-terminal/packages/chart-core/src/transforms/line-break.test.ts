/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests for the Line Break transform: the pinned
 * OpenTern test vector, the renderer adaptations (stamps, finality,
 * volume), the line-count clamp and the unusable-input guards.
 */

import {describe, expect, it} from 'vitest';
import type {ChartBar} from '../chart-port';
import {DEFAULT_LINE_BREAK_LINES, toLineBreaks} from './line-break';

/**
 * Builds a final one-minute bar.
 * @param i Minute index; the bar starts `i` minutes after the epoch.
 * @param o Opening price.
 * @param h Highest price.
 * @param l Lowest price.
 * @param c Closing price.
 * @return Bar.
 */
function bar(i: number, o: number, h: number, l: number, c: number): ChartBar {
  return {
    timeMs: i * 60_000,
    open: o,
    high: h,
    low: l,
    close: c,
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

describe('toLineBreaks', () => {
  it('reverses a line only past the extreme of the last lines', () => {
    // OpenTern's line_break_reverses_past_three_lines vector.
    const bars = [
      bar(0, 10, 11, 10, 11),
      bar(1, 11, 12, 11, 12),
      bar(2, 12, 13, 12, 13),
      // Inside the last three lines' range: nothing.
      bar(3, 13, 13, 10.5, 10.5),
      // Below all three: a down line from the last line's bottom.
      bar(4, 10.5, 10.5, 9, 9),
    ];
    const lines = toLineBreaks(bars, DEFAULT_LINE_BREAK_LINES);
    expect(lines).toHaveLength(4);
    expect(pairs(lines)).toEqual([
      [10, 11],
      [11, 12],
      [12, 13],
      [12, 9],
    ]);
  });

  it('forms no first line from a flat bar', () => {
    const bars = [bar(0, 10, 10, 10, 10), bar(1, 10, 11, 10, 11)];
    expect(pairs(toLineBreaks(bars, DEFAULT_LINE_BREAK_LINES))).toEqual([
      [10, 11],
    ]);
  });

  it('continues down lines below the last close', () => {
    const bars = [
      bar(0, 12, 12, 10, 10),
      bar(1, 10, 10, 8, 8),
      bar(2, 8, 9, 7, 7),
    ];
    expect(pairs(toLineBreaks(bars, DEFAULT_LINE_BREAK_LINES))).toEqual([
      [12, 10],
      [10, 8],
      [8, 7],
    ]);
  });

  it('counts a line count below one as one', () => {
    const bars = [
      bar(0, 10, 11, 10, 11),
      bar(1, 11, 12, 11, 12),
      bar(2, 12, 12.5, 10, 10),
    ];
    // With one line in the window, the reversal breaks that line's own
    // low; with three, the close stays inside the range.
    expect(pairs(toLineBreaks(bars, 0))).toEqual([
      [10, 11],
      [11, 12],
      [11, 10],
    ]);
    expect(pairs(toLineBreaks(bars, DEFAULT_LINE_BREAK_LINES))).toEqual([
      [10, 11],
      [11, 12],
    ]);
  });

  it('absorbs the volume of bars that form no line', () => {
    const bars = [
      bar(0, 10, 11, 10, 11),
      bar(1, 11, 12, 11, 12),
      bar(2, 12, 12.5, 10, 10.5),
    ];
    // The last bar forms no line: its volume lands on the last line.
    const lines = toLineBreaks(bars, DEFAULT_LINE_BREAK_LINES);
    expect(lines).toHaveLength(2);
    expect(lines[1]?.volume).toBe(2);
  });

  it('stamps lines strictly increasing for the renderer', () => {
    // The lines finish within one second of each other: dense bars push
    // later stamps a second past the previous stamp.
    const bars = [
      bar(0, 10, 11, 10, 11),
      {...bar(1, 11, 12, 11, 12), timeMs: 1500},
      {...bar(2, 12, 13, 12, 13), timeMs: 2000},
    ];
    const stamps = toLineBreaks(bars, DEFAULT_LINE_BREAK_LINES).map(
      line => line.timeMs
    );
    expect(stamps).toEqual([0, 1500, 2500]);
  });

  it('marks a line provisional while the bar shaping it trades', () => {
    const bars = [
      bar(0, 10, 11, 10, 11),
      {...bar(1, 11, 12, 11, 12), final: false},
    ];
    const lines = toLineBreaks(bars, DEFAULT_LINE_BREAK_LINES);
    expect(lines[1]?.final).toBe(false);
  });

  it('keeps finality when a trading bar only adds volume', () => {
    const bars = [
      bar(0, 10, 11, 10, 11),
      bar(1, 11, 12, 11, 12),
      {...bar(2, 12, 12.5, 10, 10.5), final: false},
    ];
    const lines = toLineBreaks(bars, DEFAULT_LINE_BREAK_LINES);
    // The trading bar forms no line: the last line's finality is unchanged.
    expect(lines[1]?.final).toBe(true);
    expect(lines[1]?.volume).toBe(2);
  });

  it('builds nothing from no bars or only flat bars', () => {
    expect(toLineBreaks([], DEFAULT_LINE_BREAK_LINES)).toEqual([]);
    expect(
      toLineBreaks([bar(0, 10, 10, 10, 10)], DEFAULT_LINE_BREAK_LINES)
    ).toEqual([]);
  });
});
