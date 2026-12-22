/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Trendline between two time/price anchors, optionally
 * extended left and/or right.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {
  anchorPoints,
  applyStroke,
  distanceToSegment,
  drawHandles,
  drawLabel,
  extendSegment,
  hitHandles,
  measureLines,
  measureStats,
  strokePath,
  type Point,
  type RenderState,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/**
 * Paints the line's stats (TradingView's info line): the price change with
 * its percent and ticks, the bars and time spanned, the volume when known
 * and the angle on screen, beside the line's right end.
 * @param ctx Context to paint on.
 * @param doc Drawing whose first two anchors span the stats.
 * @param a First anchor, in CSS pixels.
 * @param b Second anchor, in CSS pixels.
 * @param state Render state (bars, tick size, palette).
 */
function paintStats(
  ctx: CanvasRenderingContext2D,
  doc: DrawingDocument,
  a: Point,
  b: Point,
  state: RenderState
): void {
  const [from, to] = doc.anchors;
  if (!from || !to) return;
  const stats = measureStats(
    from,
    to,
    state.bars ?? [],
    state.durationMs,
    state.tickSize
  );
  // Screen angle, counter-clockwise from the right as on a protractor.
  const angle = Math.round((Math.atan2(a.y - b.y, b.x - a.x) * 180) / Math.PI);
  const lines = [...measureLines(stats, state.tickSize), `${angle}\u00b0`];
  const x = Math.max(a.x, b.x) + 8;
  const top = (a.y + b.y) / 2 - ((lines.length - 1) * 16) / 2;
  const color = doc.style.text_color ?? doc.style.color;
  lines.forEach(
    (line, i) => void drawLabel(ctx, line, x, top + i * 16, color, state)
  );
}

/**
 * Returns whether a line drawing shows its stats.
 * @param doc Drawing.
 * @return True when `props.stats` is true.
 */
function showsStats(doc: DrawingDocument): boolean {
  return (doc.props as Record<string, unknown> | undefined)?.stats === true;
}

/** Trendline tool. */
export const trendlineTool: ToolPlugin = {
  manifest: {
    id: 'trendline',
    version: 1,
    get displayName() {
      return translate('Trendline', 'packages');
    },
    group: 'lines',
    icon: 'trending-up',
    anchorCount: 2,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 2,
    line_style: 'solid',
    extend_left: false,
    extend_right: false,
  }),
  render(ctx, doc, transform, state) {
    const [a, b] = anchorPoints(transform, doc) ?? [];
    if (!a || !b) return;
    applyStroke(ctx, doc.style, state);
    const [start, end] = extendSegment(
      a,
      b,
      transform.width,
      doc.style.extend_left === true,
      doc.style.extend_right === true
    );
    strokePath(ctx, [start, end]);
    if (showsStats(doc)) paintStats(ctx, doc, a, b, state);
    drawHandles(ctx, [a, b], state);
  },
  hitTest(doc, transform, point, tolerance) {
    const [a, b] = anchorPoints(transform, doc) ?? [];
    if (!a || !b) return null;
    const handle = hitHandles([a, b], point, tolerance);
    if (handle) return handle;
    const [start, end] = extendSegment(
      a,
      b,
      transform.width,
      doc.style.extend_left === true,
      doc.style.extend_right === true
    );
    return distanceToSegment(point, start, end) <= tolerance
      ? {part: 'body'}
      : null;
  },
  describe: doc =>
    `Trendline from ${doc.anchors[0]?.price ?? '?'} to ${doc.anchors[1]?.price ?? '?'}`,
};

/**
 * Info line: a trendline that shows its stats (change, percent, bars, time,
 * volume and angle) from the start. Its documents keep the `info-line` tool
 * id; the stats can be turned off like any trendline's (`props.stats`).
 */
export const infoLineTool: ToolPlugin = {
  ...trendlineTool,
  manifest: {
    id: 'info-line',
    version: 1,
    get displayName() {
      return translate('Info line', 'packages');
    },
    group: 'lines',
    icon: 'ruler',
    anchorCount: 2,
  },
  defaultProps: () => ({stats: true}),
  describe: doc =>
    `Info line from ${doc.anchors[0]?.price ?? '?'} to ${doc.anchors[1]?.price ?? '?'}`,
};
