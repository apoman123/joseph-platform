/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the trendline tool.
 */

import {describe, expect, it} from 'vitest';
import {
  TRANSFORM,
  makeDoc,
  manifestProblems,
  renderOps,
  texts,
} from '../testing/harness';
import {infoLineTool, trendlineTool as tool} from '.';

describe('trendline', () => {
  const doc = makeDoc(tool, [
    {time_ms: 600_000, price: '150'},
    {time_ms: 1_200_000, price: '160'},
  ]);
  it('has a valid manifest', () =>
    void expect(manifestProblems(tool)).toEqual([]));
  it('draws between anchors and extends when asked', () => {
    expect(renderOps(tool, doc).find(o => o.op === 'moveTo')?.args).toEqual([
      100, 250,
    ]);
    const extended = {
      ...doc,
      style: {...doc.style, extend_left: true, extend_right: true},
    };
    const ops = renderOps(tool, extended);
    expect(ops.find(o => o.op === 'moveTo')?.args[0]).toBe(0);
    expect(tool.hitTest(extended, TRANSFORM, {x: 500, y: 50}, 6)).toEqual({
      part: 'body',
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 500, y: 50}, 6)).toBeNull();
  });
  it('hits handles before the body', () => {
    expect(tool.hitTest(doc, TRANSFORM, {x: 200, y: 200}, 6)).toEqual({
      part: 'handle',
      handleIndex: 1,
    });
    expect(tool.hitTest(doc, TRANSFORM, {x: 150, y: 225}, 6)).toEqual({
      part: 'body',
    });
  });

  it('shows stats when props.stats is on, as the info line does', () => {
    expect(texts(renderOps(tool, doc))).toEqual([]);
    const stats = {...doc, props: {stats: true}};
    expect(texts(renderOps(tool, stats))).toEqual([
      '10.0 (+6.67%) 100',
      '10 bars, 10m',
      '27\u00b0',
    ]);
    expect(manifestProblems(infoLineTool)).toEqual([]);
    const info = makeDoc(infoLineTool, doc.anchors);
    expect(info.tool_id).toBe('info-line');
    expect(info.props).toEqual({stats: true});
    expect(texts(renderOps(infoLineTool, info))).toHaveLength(3);
  });
});
