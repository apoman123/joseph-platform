/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the flat top/bottom tool.
 */

import {describe, expect, it} from 'vitest';
import {
  TRANSFORM,
  makeDoc,
  manifestProblems,
  renderOps,
} from '../testing/harness';
import {flatGeometry, flatTopBottomTool as tool} from '.';

describe('flat-top-bottom', () => {
  // A (100, 250), B (300, 150); the flat price 140 is y = 300, clicked at
  // x = 500 (only its price counts).
  const doc = makeDoc(tool, [
    {time_ms: 600_000, price: '150'},
    {time_ms: 1_800_000, price: '170'},
    {time_ms: 3_000_000, price: '140'},
  ]);

  it('has a valid manifest needing three anchors', () => {
    expect(manifestProblems(tool)).toEqual([]);
    expect(tool.manifest.anchorCount).toBe(3);
  });

  it('runs the flat line at the third price over the trend span', () => {
    const g = flatGeometry(
      {x: 100, y: 250},
      {x: 300, y: 150},
      {x: 500, y: 300},
      1000,
      false,
      false
    );
    expect(g.flat).toEqual([
      {x: 100, y: 300},
      {x: 300, y: 300},
    ]);
    expect(g.handles[2]).toEqual({x: 300, y: 300});
    const ops = renderOps(tool, doc);
    expect(ops.some(o => o.op === 'fill')).toBe(true);
    const extended = flatGeometry(
      {x: 100, y: 250},
      {x: 300, y: 150},
      {x: 500, y: 300},
      1000,
      false,
      true
    );
    expect(extended.flat[1]).toEqual({x: 1000, y: 300});
  });

  it('hits handles, lines and the band', () => {
    expect(tool.hitTest(doc, TRANSFORM, {x: 300, y: 300}, 6)).toEqual({
      part: 'handle',
      handleIndex: 2,
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 200, y: 300}, 6)).toEqual({
      part: 'body',
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 200, y: 260}, 6)).toEqual({
      part: 'body',
    });
    const unfilled = {...doc, style: {...doc.style, fill_color: null}};
    expect(tool.hitTest(unfilled, TRANSFORM, {x: 200, y: 260}, 6)).toBeNull();
    expect(tool.hitTest(doc, TRANSFORM, {x: 600, y: 50}, 6)).toBeNull();
  });
});
