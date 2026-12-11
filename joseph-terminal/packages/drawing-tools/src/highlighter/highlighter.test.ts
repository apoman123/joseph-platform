/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the highlighter tool.
 */

import {describe, expect, it} from 'vitest';
import {
  STATE,
  TRANSFORM,
  makeDoc,
  manifestProblems,
  renderOps,
} from '../testing/harness';
import {HIGHLIGHT_ALPHA, highlighterTool as tool} from '.';

describe('highlighter', () => {
  const doc = makeDoc(tool, [
    {time_ms: 0, price: '150'},
    {time_ms: 600_000, price: '150'},
    {time_ms: 1_200_000, price: '160'},
  ]);

  it('is a wide freehand tool', () => {
    expect(manifestProblems(tool)).toEqual([]);
    expect(tool.manifest.creation).toBe('freehand');
    expect(tool.defaultStyle(STATE.palette).line_width).toBe(20);
  });

  it('paints see-through unless the colour has its own alpha', () => {
    const alphas = (d: typeof doc) =>
      renderOps(tool, d)
        .filter(o => o.op === 'set:globalAlpha')
        .map(o => o.args[0]);
    expect(alphas(doc)).toContain(HIGHLIGHT_ALPHA);
    const own = {...doc, style: {...doc.style, color: '#e66fd280'}};
    expect(alphas(own)).toContain(1);
  });

  it('hits within half the stroke width', () => {
    expect(tool.hitTest(doc, TRANSFORM, {x: 50, y: 259}, 6)).toEqual({
      part: 'body',
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 50, y: 270}, 6)).toBeNull();
    expect(tool.hitTest(doc, TRANSFORM, {x: 200, y: 200}, 6)).toEqual({
      part: 'handle',
      handleIndex: 2,
    });
  });
});
