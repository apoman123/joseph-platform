/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Cross line: a horizontal and a vertical line through one
 * time/price anchor, across the whole plot.
 *
 * - Anchors: `[P]`.
 * - Hit-testing: the handle at P, then either line.
 * - Style options: color, width, dash; `show_labels` (on by default) puts
 *   the price at the right edge.
 */

import {
  anchorPoints,
  applyStroke,
  drawHandles,
  drawLabel,
  formatPrice,
  hitHandles,
  strokePath,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Cross line tool. */
export const crossLineTool: ToolPlugin = {
  manifest: {
    id: 'cross-line',
    version: 1,
    get displayName() {
      return translate('Cross line', 'packages');
    },
    group: 'lines',
    icon: 'crosshair',
    anchorCount: 1,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 1,
    line_style: 'solid',
    show_labels: true,
  }),
  render(ctx, doc, transform, state) {
    const [p] = anchorPoints(transform, doc) ?? [];
    const anchor = doc.anchors[0];
    if (!p || !anchor) return;
    applyStroke(ctx, doc.style, state);
    strokePath(ctx, [
      {x: 0, y: p.y},
      {x: transform.width, y: p.y},
    ]);
    strokePath(ctx, [
      {x: p.x, y: 0},
      {x: p.x, y: transform.height},
    ]);
    if (doc.style.show_labels !== false) {
      const text = formatPrice(anchor.price, state.tickSize);
      const width = text.length * 6;
      drawLabel(
        ctx,
        text,
        transform.width - width - 6,
        p.y - 10,
        doc.style.text_color ?? doc.style.color,
        state
      );
    }
    drawHandles(ctx, [p], state);
  },
  hitTest(doc, transform, point, tolerance) {
    const [p] = anchorPoints(transform, doc) ?? [];
    if (!p) return null;
    return (
      hitHandles([p], point, tolerance) ??
      (Math.abs(point.y - p.y) <= tolerance ||
      Math.abs(point.x - p.x) <= tolerance
        ? {part: 'body'}
        : null)
    );
  },
  describe: doc => `Cross line at ${doc.anchors[0]?.price ?? '?'}`,
};
