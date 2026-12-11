/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the cross line tool.
 */

import {describe, expect, it} from 'vitest';
import {
  TRANSFORM,
  makeDoc,
  manifestProblems,
  renderOps,
  texts,
} from '../testing/harness';
import {crossLineTool as tool} from '.';

describe('cross-line', () => {
  // P at (100, 250).
  const doc = makeDoc(tool, [{time_ms: 600_000, price: '150'}]);

  it('has a valid manifest needing one anchor', () => {
    expect(manifestProblems(tool)).toEqual([]);
    expect(tool.manifest.anchorCount).toBe(1);
  });

  it('draws both lines across the plot and the price label', () => {
    const ops = renderOps(tool, doc);
    const moves = ops.filter(o => o.op === 'moveTo').map(o => o.args);
    expect(moves).toContainEqual([0, 250]);
    expect(moves).toContainEqual([100, 0]);
    expect(texts(ops)).toEqual(['150.0']);
    const hidden = {...doc, style: {...doc.style, show_labels: false}};
    expect(texts(renderOps(tool, hidden))).toEqual([]);
  });

  it('hits the handle, then either line', () => {
    expect(tool.hitTest(doc, TRANSFORM, {x: 101, y: 251}, 6)).toEqual({
      part: 'handle',
      handleIndex: 0,
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 800, y: 252}, 6)).toEqual({
      part: 'body',
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 98, y: 20}, 6)).toEqual({
      part: 'body',
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 400, y: 100}, 6)).toBeNull();
  });
});
