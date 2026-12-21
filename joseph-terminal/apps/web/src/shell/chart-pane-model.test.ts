/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview The chart canvas caption the pane gives its canvas. */

import {describe, expect, it} from 'vitest';
import {chartCanvasCaption} from './chart-pane-model';

/**
 * Builds a display bar with fixed numbers.
 * @param final Whether the bar is final (closed).
 * @return Bar.
 */
function bar(final: boolean) {
  return {
    timeMs: 60_000,
    open: 100,
    high: 110,
    low: 90,
    close: 105,
    volume: 1000,
    final,
  };
}

describe('chartCanvasCaption', () => {
  it('names the chart before any bar arrives', () => {
    expect(chartCanvasCaption('BTCUSD', '1h', null)).toBe('Chart BTCUSD 1h');
  });

  it('reports a closed last bar', () => {
    expect(chartCanvasCaption('BTCUSD', '1h', bar(true))).toBe(
      'Chart BTCUSD 1h, last bar closed'
    );
  });

  it('reports a forming last bar', () => {
    expect(chartCanvasCaption('BTCUSD', '1h', bar(false))).toBe(
      'Chart BTCUSD 1h, last bar forming'
    );
  });
});
