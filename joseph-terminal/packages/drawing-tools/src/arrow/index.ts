/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Arrow: an annotation line with an arrowhead at the second
 * anchor, used to point at a level or a candle.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {
  anchorPoints,
  applyStroke,
  distanceToSegment,
  drawHandles,
  drawLabel,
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
 * Base arrowhead barb length in CSS pixels; each unit of line width adds
 * 2 px.
 */
const HEAD_PX = 9;

/**
 * Computes the two barbs of an arrowhead.
 * @param from Tail, in CSS pixels.
 * @param to Tip, in CSS pixels.
 * @param length Barb length in CSS pixels.
 * @return Barb ends on either side of the shaft, in CSS pixels.
 */
export function arrowHead(
  from: Point,
  to: Point,
  length: number
): [Point, Point] {
  const angle = Math.atan2(to.y - from.y, to.x - from.x);
  // Each barb is π/7 (about 26 degrees) off the shaft.
  const spread = Math.PI / 7;
  return [
    {
      x: to.x - length * Math.cos(angle - spread),
      y: to.y - length * Math.sin(angle - spread),
    },
    {
      x: to.x - length * Math.cos(angle + spread),
      y: to.y - length * Math.sin(angle + spread),
    },
  ];
}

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

/** Arrow tool. */
export const arrowTool: ToolPlugin = {
  manifest: {
    id: 'arrow',
    version: 1,
    get displayName() {
      return translate('Arrow', 'packages');
    },
    group: 'annotation',
    icon: 'arrow-right',
    anchorCount: 2,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 2,
    line_style: 'solid',
  }),
  render(ctx, doc, transform, state) {
    const [a, b] = anchorPoints(transform, doc) ?? [];
    if (!a || !b) return;
    applyStroke(ctx, doc.style, state);
    strokePath(ctx, [a, b]);
    const [left, right] = arrowHead(a, b, HEAD_PX + doc.style.line_width * 2);
    ctx.setLineDash([]);
    ctx.fillStyle = doc.style.color;
    ctx.beginPath();
    ctx.moveTo(b.x, b.y);
    ctx.lineTo(left.x, left.y);
    ctx.lineTo(right.x, right.y);
    ctx.closePath();
    ctx.fill();
    if (showsStats(doc)) paintStats(ctx, doc, a, b, state);
    drawHandles(ctx, [a, b], state);
  },
  hitTest(doc, transform, point, tolerance) {
    const [a, b] = anchorPoints(transform, doc) ?? [];
    if (!a || !b) return null;
    return (
      hitHandles([a, b], point, tolerance) ??
      (distanceToSegment(point, a, b) <= tolerance ? {part: 'body'} : null)
    );
  },
  describe: doc => `Arrow pointing at ${doc.anchors[1]?.price ?? '?'}`,
};
