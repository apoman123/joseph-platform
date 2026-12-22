/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Ray: a line from the first anchor through the second that
 * continues past it to the plot edge. `extend_left` also extends it back
 * past the first anchor; turning `extend_right` off leaves a segment.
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

/** Ray tool. */
export const rayTool: ToolPlugin = {
  manifest: {
    id: 'ray',
    version: 1,
    get displayName() {
      return translate('Ray', 'packages');
    },
    group: 'lines',
    icon: 'move-up-right',
    anchorCount: 2,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 2,
    line_style: 'solid',
    extend_left: false,
    extend_right: true,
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
      doc.style.extend_right !== false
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
      doc.style.extend_right !== false
    );
    return distanceToSegment(point, start, end) <= tolerance
      ? {part: 'body'}
      : null;
  },
  describe: doc =>
    `Ray from ${doc.anchors[0]?.price ?? '?'} through ${doc.anchors[1]?.price ?? '?'}`,
};
