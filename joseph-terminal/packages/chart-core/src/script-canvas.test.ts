/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests of the script canvas primitives: colors, sizes,
 * markers, labels, segments, curves and tables.
 */

import {describe, expect, it} from 'vitest';
import {
  dashFor,
  extendSegment,
  paintLabel,
  paintMarker,
  paintSegment,
  paintTable,
  scaleAlpha,
  scriptColor,
  scriptFont,
  textLines,
  textSizePx,
  tracePolyline,
  wrapLines,
  type TableCellPaint,
} from './script-canvas';
import {createRecordingContext} from './testing/fake-chart-port';

/**
 * Builds a table cell with defaults.
 * @param column Column.
 * @param row Row.
 * @param text Text.
 * @param extra Overrides.
 * @return Cell.
 */
function cell(
  column: number,
  row: number,
  text: string,
  extra: Partial<TableCellPaint> = {}
): TableCellPaint {
  return {
    column,
    row,
    lines: textLines(text),
    textColor: '#ffffff',
    background: null,
    size: 12,
    widthPct: 0,
    heightPct: 0,
    halign: 'center',
    valign: 'middle',
    tooltip: '',
    ...extra,
  };
}

describe('script colors and sizes', () => {
  it('accepts literal hex colors and drops transparent ones', () => {
    expect(scriptColor('#2962ff')).toBe('#2962ff');
    expect(scriptColor('#2962ff80')).toBe('#2962ff80');
    expect(scriptColor('#2962ff00')).toBeNull();
    expect(scriptColor('red')).toBeNull();
    expect(scriptColor('url(x)')).toBeNull();
    expect(scaleAlpha('#2962ff', 0.5)).toBe('#2962ff80');
    expect(scaleAlpha('#abc', 1)).toBe('#aabbccff');
  });

  it('maps Pine sizes, dashes and fonts', () => {
    expect(textSizePx('tiny')).toBe(8);
    expect(textSizePx('huge')).toBe(24);
    expect(textSizePx(14)).toBe(14);
    expect(textSizePx('18')).toBe(18);
    expect(textSizePx('bogus')).toBe(12);
    expect(dashFor('dotted', 2)).toEqual([2, 4]);
    expect(dashFor('dashed')).toEqual([4, 3]);
    expect(dashFor('arrow_right')).toEqual([]);
    expect(scriptFont(10, 'bold_italic', 'monospace')).toBe(
      'italic bold 10px monospace'
    );
    expect(textLines('a\nb')).toEqual(['a', 'b']);
    expect(textLines(null)).toEqual([]);
  });
});

describe('markers and labels', () => {
  it('draws each plotshape shape at its size', () => {
    for (const shape of [
      'triangle_up',
      'triangledown',
      'arrow_up',
      'arrowdown',
      'circle',
      'cross',
      'xcross',
      'diamond',
      'square',
      'label_up',
      'labeldown',
      'flag',
    ]) {
      const {ctx, calls} = createRecordingContext();
      const rect = paintMarker(ctx, shape, {x: 50, y: 50}, 10, '#ff0000');
      expect(rect).toEqual({x: 45, y: 45, width: 10, height: 10});
      expect(
        calls.some(call => call.op === 'fill' || call.op === 'stroke')
      ).toBe(true);
    }
  });

  it('puts a label_down bubble above its anchor with a pointer', () => {
    const {ctx, calls} = createRecordingContext();
    const rect = paintLabel(ctx, {
      at: {x: 100, y: 100},
      lines: ['High'],
      style: 'label_down',
      color: '#2962ff',
      textColor: '#ffffff',
      size: 12,
      shapeSize: 14,
      textAlign: 'center',
    });
    expect(rect.y + rect.height).toBe(100);
    expect(rect.y).toBeLessThan(100 - 12);
    expect(calls.filter(call => call.op === 'fill')).toHaveLength(2);
    expect(calls.find(call => call.op === 'fillText')?.args[0]).toBe('High');
  });

  it('places corner, side and centered bubbles around the anchor', () => {
    const place = (style: string) => {
      const {ctx} = createRecordingContext();
      return paintLabel(ctx, {
        at: {x: 100, y: 100},
        lines: ['ab'],
        style,
        color: '#000000',
        textColor: '#ffffff',
        size: 12,
        shapeSize: 14,
        textAlign: 'left',
      });
    };
    expect(place('label_up').y).toBe(100);
    expect(place('label_left').x).toBe(100);
    const right = place('label_right');
    expect(right.x + right.width).toBe(100);
    const center = place('label_center');
    expect(center.x + center.width / 2).toBe(100);
    expect(place('label_upper_left').x).toBe(100);
    expect(place('label_lower_right').y).toBeLessThan(100);
  });

  it('draws shape styles with text and outlined text', () => {
    const {ctx, calls} = createRecordingContext();
    paintLabel(ctx, {
      at: {x: 10, y: 10},
      lines: ['up'],
      style: 'triangleup',
      color: '#00ff00',
      textColor: '#ffffff',
      size: 10,
      shapeSize: 10,
      textAlign: 'center',
    });
    paintLabel(ctx, {
      at: {x: 10, y: 10},
      lines: ['outlined'],
      style: 'text_outline',
      color: '#000000',
      textColor: '#ffffff',
      size: 10,
      shapeSize: 10,
      textAlign: 'center',
    });
    expect(calls.map(call => call.op)).toContain('strokeText');
    expect(
      calls.filter(call => call.op === 'fillText').map(call => call.args[0])
    ).toEqual(['up', 'outlined']);
  });
});

describe('segments and curves', () => {
  it('extends segments past the pane edges', () => {
    const [a, b] = extendSegment({x: 10, y: 10}, {x: 20, y: 20}, 'both', 100);
    expect(a.x).toBeLessThan(0);
    expect(b.x).toBeGreaterThan(100);
    expect(b.y - b.x).toBeCloseTo(0);
    expect(extendSegment({x: 1, y: 1}, {x: 2, y: 2}, 'none', 100)).toEqual([
      {x: 1, y: 1},
      {x: 2, y: 2},
    ]);
  });

  it('draws arrowheads for arrow styles', () => {
    const {ctx, calls} = createRecordingContext();
    paintSegment(
      ctx,
      {x: 0, y: 0},
      {x: 50, y: 0},
      {color: '#fff', width: 2, style: 'arrow_both', extend: 'none'},
      100
    );
    expect(calls.filter(call => call.op === 'fill')).toHaveLength(2);
  });

  it('traces curved polylines with bezier segments', () => {
    const {ctx, calls} = createRecordingContext();
    tracePolyline(
      ctx,
      [
        {x: 0, y: 0},
        {x: 10, y: 10},
        {x: 20, y: 0},
      ],
      true,
      true
    );
    expect(calls.filter(call => call.op === 'bezierCurveTo')).toHaveLength(3);
    expect(calls.at(-1)?.op).toBe('closePath');
  });

  it('wraps words to a width', () => {
    const {ctx} = createRecordingContext();
    expect(wrapLines(ctx, ['aaa bbb ccc'], 45)).toEqual(['aaa bbb', 'ccc']);
  });
});

describe('tables', () => {
  it('anchors a table to the pane and lays out merged cells', () => {
    const {ctx, calls} = createRecordingContext();
    const hits = paintTable(
      ctx,
      {
        position: 'top_right',
        columns: 2,
        rows: 2,
        cells: [
          cell(0, 0, 'Merged header', {background: '#123456', tooltip: 'tip'}),
          cell(0, 1, 'A'),
          cell(1, 1, 'B', {textColor: '#ff0000'}),
        ],
        merges: [[0, 0, 1, 0]],
        background: '#000000',
        frameColor: '#ffffff',
        frameWidth: 1,
        borderColor: '#888888',
        borderWidth: 1,
      },
      {width: 400, height: 300}
    );
    expect(hits).toHaveLength(3);
    const [header, a, b] = hits;
    expect(header?.tooltip).toBe('tip');
    // The merged header spans both columns.
    expect(header?.rect.width).toBeCloseTo(
      (b?.rect.x ?? 0) + (b?.rect.width ?? 0) - (a?.rect.x ?? 0)
    );
    // Right-anchored: the table ends 8 px (plus the frame) from the edge.
    expect((b?.rect.x ?? 0) + (b?.rect.width ?? 0)).toBeCloseTo(400 - 8 - 1);
    expect(header?.rect.y).toBeCloseTo(8 + 1);
    expect(calls.some(call => call.op === 'strokeRect')).toBe(true);
  });

  it('sizes cells by percent of the pane and positions bottom center', () => {
    const {ctx} = createRecordingContext();
    const [only] = paintTable(
      ctx,
      {
        position: 'bottom_center',
        columns: 1,
        rows: 1,
        cells: [cell(0, 0, 'x', {widthPct: 50, heightPct: 10})],
        merges: [],
        background: null,
        frameColor: null,
        frameWidth: 0,
        borderColor: null,
        borderWidth: 0,
      },
      {width: 400, height: 300}
    );
    expect(only?.rect).toEqual({x: 100, y: 262, width: 200, height: 30});
  });
});
