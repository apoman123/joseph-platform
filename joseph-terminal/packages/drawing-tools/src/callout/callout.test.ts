/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the callout tool.
 */

import {describe, expect, it} from 'vitest';
import {
  TRANSFORM,
  makeDoc,
  manifestProblems,
  renderOps,
  texts,
} from '../testing/harness';
import {CALLOUT_TEXT, bubbleRect, calloutTool as tool} from '.';

describe('callout', () => {
  // Spot (100, 250); bubble corner (300, 100).
  const doc = {
    ...makeDoc(tool, [
      {time_ms: 600_000, price: '150'},
      {time_ms: 1_800_000, price: '180'},
    ]),
    text: 'Breakout\nretest',
  };

  it('has a valid manifest and default text', () => {
    expect(manifestProblems(tool)).toEqual([]);
    expect(tool.defaultText?.()).toBe(CALLOUT_TEXT);
  });

  it('writes each line in the bubble with the chosen font and alignment', () => {
    const styled = {...doc, props: {bold: true, italic: true}};
    const ops = renderOps(tool, styled);
    expect(texts(ops)).toEqual(['Breakout', 'retest']);
    expect(ops.find(o => o.op === 'set:font')?.args[0] as string).toMatch(
      /^italic bold 14px/
    );
    const centred = {...doc, props: {text_align: 'center'}};
    expect(
      renderOps(tool, centred).find(o => o.op === 'set:textAlign')?.args
    ).toEqual(['center']);
    expect(ops.some(o => o.op === 'roundRect')).toBe(true);
  });

  it('hits handles and the bubble', () => {
    const rect = bubbleRect(doc, {x: 300, y: 100});
    expect(rect.height).toBe(2 * 18 + 16 - 4);
    expect(tool.hitTest(doc, TRANSFORM, {x: 100, y: 250}, 6)).toEqual({
      part: 'handle',
      handleIndex: 0,
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 320, y: 120}, 6)).toEqual({
      part: 'body',
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 200, y: 400}, 6)).toBeNull();
  });
});
