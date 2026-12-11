/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the Elliott triangle wave tool.
 */

import {describe, expect, it} from 'vitest';
import {
  TRANSFORM,
  makeDoc,
  manifestProblems,
  renderOps,
  texts,
} from '../testing/harness';
import {elliottTriangleTool as tool} from '.';

describe('elliott-triangle', () => {
  const doc = makeDoc(tool, [
    {time_ms: 0, price: '120'},
    {time_ms: 600_000, price: '180'},
    {time_ms: 1_200_000, price: '130'},
    {time_ms: 1_800_000, price: '170'},
    {time_ms: 2_400_000, price: '140'},
    {time_ms: 3_000_000, price: '160'},
  ]);

  it('has a valid manifest needing six anchors', () => {
    expect(manifestProblems(tool)).toEqual([]);
    expect(tool.manifest.anchorCount).toBe(6);
  });

  it('labels waves (A) to (E) and draws the two boundaries', () => {
    const ops = renderOps(tool, doc);
    expect(texts(ops)).toEqual(['(0)', '(A)', '(B)', '(C)', '(D)', '(E)']);
    // Boundaries are dashed guides from (A) and (B).
    expect(ops.filter(o => o.op === 'moveTo').map(o => o.args)).toEqual(
      expect.arrayContaining([
        [100, 100],
        [200, 350],
      ])
    );
    expect(tool.describe?.(doc)).toBe('Triangle waves (A) to (E), 180 to 160');
  });

  it('hits handles by anchor index and the boundaries', () => {
    expect(tool.hitTest(doc, TRANSFORM, {x: 500, y: 200}, 6)).toEqual({
      part: 'handle',
      handleIndex: 5,
    });
    // The (A)-(C) boundary runs from (100, 100) through (300, 150) on to
    // x = 500: at x = 450, y = 187.5.
    expect(tool.hitTest(doc, TRANSFORM, {x: 450, y: 187}, 6)).toEqual({
      part: 'body',
    });
  });
});
