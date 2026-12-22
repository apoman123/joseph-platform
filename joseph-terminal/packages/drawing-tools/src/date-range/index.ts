/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Date range and date and price range: measuring boxes
 * between two anchors.
 *
 * - Anchors: `[A, B]`, the box's corners.
 * - Date range (`date-range`): an arrow from A's time to B's time across
 *   the box and a label with the bars, the time spanned and the volume of
 *   the bars in between (when the bars report one).
 * - Date and price range (`date-price-range`): arrows along both axes and
 *   a label with the price change, its percent and ticks, then the bars,
 *   time and volume.
 * - Bars are counted on the chart's bars (session bars, so time between
 *   sessions is not counted), as the quick measure does.
 * - Hit-testing: handles, then the box.
 * - Style options: color, width, dash; `fill_color` tints the box (null
 *   turns it off); `text_color` colours the label.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {
  anchorPoints,
  applyStroke,
  drawHandles,
  drawLabel,
  formatSpan,
  hitHandles,
  measureLines,
  measureStats,
  pointInRect,
  rectFromPoints,
  strokePath,
  type Point,
  type RenderState,
  type ToolPalette,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/**
 * Strokes an arrow from one point to another with a small head.
 * @param ctx Context to paint on.
 * @param from Tail, in CSS pixels.
 * @param to Tip, in CSS pixels.
 */
function arrow(ctx: CanvasRenderingContext2D, from: Point, to: Point): void {
  strokePath(ctx, [from, to]);
  const angle = Math.atan2(to.y - from.y, to.x - from.x);
  const size = 7;
  strokePath(ctx, [
    {
      x: to.x - size * Math.cos(angle - Math.PI / 6),
      y: to.y - size * Math.sin(angle - Math.PI / 6),
    },
    to,
    {
      x: to.x - size * Math.cos(angle + Math.PI / 6),
      y: to.y - size * Math.sin(angle + Math.PI / 6),
    },
  ]);
}

/**
 * Returns a range's label lines.
 * @param doc Drawing.
 * @param state Render state (bars, bar duration and tick size).
 * @param withPrice Whether the price change leads the label.
 * @return Lines.
 */
export function rangeLines(
  doc: DrawingDocument,
  state: RenderState,
  withPrice: boolean
): string[] {
  const [a, b] = doc.anchors;
  if (!a || !b) return [];
  const stats = measureStats(
    a,
    b,
    state.bars ?? [],
    state.durationMs,
    state.tickSize
  );
  if (withPrice) return measureLines(stats, state.tickSize);
  const lines = [`${stats.bars} bars, ${formatSpan(stats.spanMs)}`];
  const all = measureLines(stats, state.tickSize);
  const volume = all.find(line => line.startsWith('Vol '));
  if (volume) lines.push(volume);
  return lines;
}

/**
 * Builds a range plugin.
 * @param manifest Toolbar entry and stored tool id.
 * @param withPrice Whether the range also measures price.
 * @return Tool plugin.
 */
function rangePlugin(
  manifest: ToolPlugin['manifest'],
  withPrice: boolean
): ToolPlugin {
  return {
    manifest,
    defaultStyle: (palette: ToolPalette) => ({
      color: palette.user,
      line_width: 1,
      line_style: 'solid',
      // A hex alpha byte on the `#rrggbb` user color: 0x22, about 13 %.
      fill_color: `${palette.user}22`,
    }),
    render(ctx, doc, transform, state) {
      const [a, b] = anchorPoints(transform, doc) ?? [];
      if (!a || !b) return;
      const rect = rectFromPoints(a, b);
      if (doc.style.fill_color) {
        ctx.fillStyle = doc.style.fill_color;
        ctx.fillRect(rect.x, rect.y, rect.width, rect.height);
      }
      applyStroke(ctx, doc.style, state);
      const middleY = rect.y + rect.height / 2;
      const middleX = rect.x + rect.width / 2;
      strokePath(ctx, [
        {x: a.x, y: rect.y},
        {x: a.x, y: rect.y + rect.height},
      ]);
      strokePath(ctx, [
        {x: b.x, y: rect.y},
        {x: b.x, y: rect.y + rect.height},
      ]);
      ctx.setLineDash([]);
      arrow(ctx, {x: a.x, y: middleY}, {x: b.x, y: middleY});
      if (withPrice) {
        strokePath(ctx, [
          {x: rect.x, y: a.y},
          {x: rect.x + rect.width, y: a.y},
        ]);
        strokePath(ctx, [
          {x: rect.x, y: b.y},
          {x: rect.x + rect.width, y: b.y},
        ]);
        arrow(ctx, {x: middleX, y: a.y}, {x: middleX, y: b.y});
      }
      const lines = rangeLines(doc, state, withPrice);
      const color = doc.style.text_color ?? doc.style.color;
      const below = withPrice && b.y > a.y;
      lines.forEach((line, i) => {
        const y = below
          ? rect.y + rect.height + 12 + i * 16
          : rect.y - 12 - (lines.length - 1 - i) * 16;
        drawLabel(ctx, line, middleX - line.length * 3, y, color, state);
      });
      drawHandles(ctx, [a, b], state);
    },
    hitTest(doc, transform, point, tolerance) {
      const [a, b] = anchorPoints(transform, doc) ?? [];
      if (!a || !b) return null;
      return (
        hitHandles([a, b], point, tolerance) ??
        (pointInRect(point, rectFromPoints(a, b), tolerance)
          ? {part: 'body'}
          : null)
      );
    },
    describe: doc =>
      `${manifest.displayName} ${new Date(doc.anchors[0]?.time_ms ?? 0).toISOString()} to ${new Date(doc.anchors[1]?.time_ms ?? 0).toISOString()}`,
  };
}

/** Date range tool. */
export const dateRangeTool: ToolPlugin = rangePlugin(
  {
    id: 'date-range',
    version: 1,
    get displayName() {
      return translate('Date range', 'packages');
    },
    group: 'measure',
    icon: 'columns-2',
    anchorCount: 2,
  },
  false
);

/** Date and price range tool. */
export const datePriceRangeTool: ToolPlugin = rangePlugin(
  {
    id: 'date-price-range',
    version: 1,
    get displayName() {
      return translate('Date and price range', 'packages');
    },
    group: 'measure',
    icon: 'ruler',
    anchorCount: 2,
  },
  true
);
