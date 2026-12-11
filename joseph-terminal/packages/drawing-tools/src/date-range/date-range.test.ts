/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the date range and date and price range tools.
 */

import {describe, expect, it} from 'vitest';
import {
  STATE,
  TRANSFORM,
  makeDoc,
  manifestProblems,
  renderOps,
  texts,
} from '../testing/harness';
import {datePriceRangeTool, dateRangeTool as tool, rangeLines} from '.';

describe('date ranges', () => {
  const doc = makeDoc(tool, [
    {time_ms: 600_000, price: '150'},
    {time_ms: 3_000_000, price: '160'},
  ]);
  const bars = Array.from({length: 60}, (_, i) => ({
    timeMs: i * 60_000,
    open: 150,
    high: 151,
    low: 149,
    close: 150,
    volume: 10,
  }));

  it('have valid manifests', () => {
    expect(manifestProblems(tool)).toEqual([]);
    expect(manifestProblems(datePriceRangeTool)).toEqual([]);
  });

  it('measures bars, time and volume, plus price for the date and price range', () => {
    expect(rangeLines(doc, {...STATE, bars}, false)).toEqual([
      '40 bars, 40m',
      'Vol 410',
    ]);
    const both = {...doc, tool_id: 'date-price-range'};
    expect(rangeLines(both, {...STATE, bars}, true)).toEqual([
      '10.0 (+6.67%) 100',
      '40 bars, 40m',
      'Vol 410',
    ]);
    expect(texts(renderOps(tool, doc))).toEqual(['40 bars, 40m']);
    expect(texts(renderOps(datePriceRangeTool, both))[0]).toBe(
      '10.0 (+6.67%) 100'
    );
  });

  it('hits handles and the box', () => {
    expect(tool.hitTest(doc, TRANSFORM, {x: 500, y: 200}, 6)).toEqual({
      part: 'handle',
      handleIndex: 1,
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 300, y: 225}, 6)).toEqual({
      part: 'body',
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 700, y: 225}, 6)).toBeNull();
  });
});
