/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the price label tool.
 */

import {describe, expect, it} from 'vitest';
import {
  TRANSFORM,
  makeDoc,
  manifestProblems,
  renderOps,
  texts,
} from '../testing/harness';
import {priceLabelTool as tool} from '.';

describe('price-label', () => {
  // P at (100, 250).
  const doc = makeDoc(tool, [{time_ms: 600_000, price: '150.26'}]);

  it('has a valid manifest needing one anchor', () => {
    expect(manifestProblems(tool)).toEqual([]);
    expect(tool.manifest.anchorCount).toBe(1);
  });

  it('shows the anchor price at the tick precision', () => {
    expect(texts(renderOps(tool, doc))).toEqual(['150.3']);
  });

  it('hits the handle and the bubble above and right of the anchor', () => {
    expect(tool.hitTest(doc, TRANSFORM, {x: 100, y: 250}, 6)).toEqual({
      part: 'handle',
      handleIndex: 0,
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 130, y: 225}, 6)).toEqual({
      part: 'body',
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 60, y: 300}, 6)).toBeNull();
  });
});
