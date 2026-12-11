/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the volume profile tools.
 */

import type {SnapBar} from '@joseph/drawing-core';
import {describe, expect, it} from 'vitest';
import {
  STATE,
  TRANSFORM,
  makeDoc,
  manifestProblems,
  type Op,
} from '../testing/harness';
import {
  DEFAULT_ROWS,
  anchoredVolumeProfileTool,
  fixedRangeVolumeProfileTool as tool,
  rowsOf,
  volumeProfile,
} from '.';

/** Ten 1-minute bars from 0: lows 110..119, highs 120..129. */
const BARS: SnapBar[] = Array.from({length: 10}, (_, i) => ({
  timeMs: i * 60_000,
  open: 115 + i,
  high: 120 + i,
  low: 110 + i,
  close: i % 2 === 0 ? 118 + i : 112 + i,
  volume: i === 5 ? 1000 : 100,
}));

/**
 * Renders with bars into a recording context.
 * @param doc Drawing.
 * @param bars Bars on the chart.
 * @param plugin Tool.
 * @return Recorded operations.
 */
function render(
  doc: ReturnType<typeof makeDoc>,
  bars: SnapBar[],
  plugin = tool
): Op[] {
  const ops: Op[] = [];
  const ctx = new Proxy<Record<string, unknown>>(
    {},
    {
      get(_target, prop: string) {
        if (prop === 'measureText') {
          return (text: string) => ({width: text.length * 6});
        }
        return (...args: unknown[]) => void ops.push({op: prop, args});
      },
      set(_target, prop: string, value: unknown) {
        ops.push({op: `set:${prop}`, args: [value]});
        return true;
      },
    }
  ) as unknown as CanvasRenderingContext2D;
  plugin.render(ctx, doc, TRANSFORM, {...STATE, bars});
  return ops;
}

describe('volume profiles', () => {
  const doc = makeDoc(tool, [
    {time_ms: 0, price: '130'},
    {time_ms: 540_000, price: '110'},
  ]);

  it('have valid manifests', () => {
    expect(manifestProblems(tool)).toEqual([]);
    expect(manifestProblems(anchoredVolumeProfileTool)).toEqual([]);
    expect(tool.manifest.anchorCount).toBe(2);
    expect(anchoredVolumeProfileTool.manifest.anchorCount).toBe(1);
    expect(rowsOf(doc)).toBe(DEFAULT_ROWS);
  });

  it('splits volume into up and down rows with a value area', () => {
    const profile = volumeProfile(BARS, 0, 540_000, 19);
    expect(profile).not.toBeNull();
    if (!profile) return;
    expect(profile.low).toBe(110);
    expect(profile.high).toBe(129);
    expect(profile.total).toBe(1900);
    const up = profile.rows.reduce((sum, row) => sum + row.up, 0);
    const down = profile.rows.reduce((sum, row) => sum + row.down, 0);
    // Bar 5 (1000) closed down; the other odd bars too.
    expect(Math.round(up)).toBe(500);
    expect(Math.round(down)).toBe(1400);
    const poc = profile.rows[profile.poc];
    expect(poc && poc.low >= 115 && poc.high <= 126).toBe(true);
    const inArea = profile.rows.filter(row => row.inValueArea);
    const areaVolume = inArea.reduce((sum, row) => sum + row.up + row.down, 0);
    expect(areaVolume).toBeGreaterThanOrEqual(1900 * 0.7 - 1e-9);
    expect(volumeProfile(BARS, 600_000 * 5, 600_000 * 6, 10)).toBeNull();
  });

  it('draws the histogram and point of control, or notes missing volume', () => {
    const ops = render(doc, BARS);
    expect(ops.filter(o => o.op === 'fillRect').length).toBeGreaterThan(10);
    const silent = BARS.map(({volume: _volume, ...bar}) => bar);
    const quiet = render(doc, silent);
    expect(quiet.filter(o => o.op === 'fillText').map(o => o.args[0])).toEqual([
      'No volume',
    ]);
  });

  it('hits the drawn range box and the handles', () => {
    render(doc, BARS);
    expect(tool.hitTest(doc, TRANSFORM, {x: 0, y: 350}, 6)).toEqual({
      part: 'handle',
      handleIndex: 0,
    });
    // y 250 is price 150, outside the drawn 110..129 span.
    expect(tool.hitTest(doc, TRANSFORM, {x: 40, y: 250}, 6)).toBeNull();
    expect(tool.hitTest(doc, TRANSFORM, {x: 40, y: 400}, 6)).toEqual({
      part: 'body',
    });
  });

  it('runs the anchored profile to the last bar', () => {
    const anchored = makeDoc(anchoredVolumeProfileTool, [
      {time_ms: 300_000, price: '120'},
    ]);
    const ops = render(anchored, BARS, anchoredVolumeProfileTool);
    const box = ops.find(o => o.op === 'fillRect');
    // From x = 50 to the last bar's x = 90.
    expect(box?.args.slice(0, 1)).toEqual([50]);
    expect(box?.args[2]).toBe(40);
  });
});
