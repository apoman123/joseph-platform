/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the arrow mark tools.
 */

import {describe, expect, it} from 'vitest';
import {
  TRANSFORM,
  makeDoc,
  manifestProblems,
  renderOps,
  texts,
} from '../testing/harness';
import {arrowMark, arrowMarkDownTool, arrowMarkUpTool as tool} from '.';

describe('arrow marks', () => {
  // Tip at (100, 250).
  const up = makeDoc(tool, [{time_ms: 600_000, price: '150'}]);
  const down = makeDoc(arrowMarkDownTool, [{time_ms: 600_000, price: '150'}]);

  it('have valid manifests needing one anchor', () => {
    expect(manifestProblems(tool)).toEqual([]);
    expect(manifestProblems(arrowMarkDownTool)).toEqual([]);
  });

  it('hang below the tip pointing up, or above it pointing down', () => {
    const outline = arrowMark({x: 100, y: 250}, true);
    expect(outline[0]).toEqual({x: 100, y: 250});
    expect(Math.max(...outline.map(p => p.y))).toBe(272);
    expect(Math.min(...arrowMark({x: 100, y: 250}, false).map(p => p.y))).toBe(
      228
    );
  });

  it('write optional text past the tail', () => {
    expect(texts(renderOps(tool, up))).toEqual([]);
    expect(texts(renderOps(tool, {...up, text: 'Buy'}))).toEqual(['Buy']);
  });

  it('hit the handle and the arrow', () => {
    expect(tool.hitTest(up, TRANSFORM, {x: 100, y: 250}, 6)).toEqual({
      part: 'handle',
      handleIndex: 0,
    });
    expect(tool.hitTest(up, TRANSFORM, {x: 101, y: 268}, 2)).toEqual({
      part: 'body',
    });
    expect(tool.hitTest(up, TRANSFORM, {x: 101, y: 232}, 2)).toBeNull();
    expect(
      arrowMarkDownTool.hitTest(down, TRANSFORM, {x: 101, y: 232}, 2)
    ).toEqual({part: 'body'});
  });
});
