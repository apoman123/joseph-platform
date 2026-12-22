/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Zone box: a user-marked price zone the trader
 * wants to watch, with a 50% midline, an optional name and an
 * optional extension to the right edge. It is an annotation only; the
 * engine's areas of interest (AOIs) are drawn by the indicator layers.
 * Each corner of the anchored box has a handle; dragging one moves that
 * corner and keeps the opposite corner in place.
 */

import {
  anchorPoints,
  applyStroke,
  boxCorners,
  distanceToRectBorder,
  drawHandles,
  drawLabel,
  formatPrice,
  hitHandles,
  moveBoxCorner,
  pointInRect,
  rectFromPoints,
  type Point,
  type Rect,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';
import {Decimal} from '@joseph/contracts';

/**
 * Lays out the zone, extended to the right edge when asked.
 * @param a First corner, in CSS pixels.
 * @param b Second corner, in CSS pixels.
 * @param width Plot width in CSS pixels.
 * @param extendRight Whether the zone runs to the right edge.
 * @return Rectangle in CSS pixels; never narrower than the two corners.
 */
export function zoneRect(
  a: Point,
  b: Point,
  width: number,
  extendRight: boolean
): Rect {
  const rect = rectFromPoints(a, b);
  return extendRight
    ? {...rect, width: Math.max(rect.width, width - rect.x)}
    : rect;
}

/**
 * Returns the midpoint of two decimal prices.
 * @param upper One price (decimal string), in either order.
 * @param lower The other price (decimal string).
 * @return Exact midpoint as a decimal string.
 * @throws `RangeError` when a price is not a decimal string.
 */
export function midPrice(upper: string, lower: string): string {
  return Decimal.parse(upper)
    .add(Decimal.parse(lower))
    .div(Decimal.parse('2'))
    .toString();
}

/** Zone box tool. */
export const zoneBoxTool: ToolPlugin = {
  manifest: {
    id: 'zone-box',
    version: 1,
    get displayName() {
      return translate('Zone box', 'packages');
    },
    group: 'shapes',
    icon: 'rectangle-horizontal',
    anchorCount: 2,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 1,
    line_style: 'solid',
    // A hex alpha byte on the `#rrggbb` user color: 0x1f, about 12 % opacity.
    fill_color: `${palette.user}1f`,
    extend_right: true,
    show_labels: true,
  }),
  render(ctx, doc, transform, state) {
    const [a, b] = anchorPoints(transform, doc) ?? [];
    if (!a || !b) return;
    const rect = zoneRect(
      a,
      b,
      transform.width,
      doc.style.extend_right === true
    );
    if (doc.style.fill_color) {
      ctx.fillStyle = doc.style.fill_color;
      ctx.fillRect(rect.x, rect.y, rect.width, rect.height);
    }
    applyStroke(ctx, doc.style, state);
    ctx.strokeRect(rect.x, rect.y, rect.width, rect.height);
    const mid = rect.y + rect.height / 2;
    ctx.setLineDash([3, 3]);
    ctx.beginPath();
    ctx.moveTo(rect.x, mid);
    ctx.lineTo(rect.x + rect.width, mid);
    ctx.stroke();
    if (doc.style.show_labels !== false) {
      const [first, second] = doc.anchors;
      const midText =
        first && second
          ? formatPrice(midPrice(first.price, second.price), state.tickSize)
          : '';
      const name = doc.text?.trim()
        ? doc.text.trim()
        : translate('Zone', 'packages');
      drawLabel(
        ctx,
        `${name} · 50% ${midText}`,
        rect.x + 4,
        rect.y + 10,
        doc.style.color,
        state
      );
    }
    drawHandles(ctx, boxCorners(a, b), state);
  },
  hitTest(doc, transform, point, tolerance) {
    const [a, b] = anchorPoints(transform, doc) ?? [];
    if (!a || !b) return null;
    const handle = hitHandles(boxCorners(a, b), point, tolerance);
    if (handle) return handle;
    const rect = zoneRect(
      a,
      b,
      transform.width,
      doc.style.extend_right === true
    );
    return pointInRect(point, rect) ||
      distanceToRectBorder(point, rect) <= tolerance
      ? {part: 'body'}
      : null;
  },
  moveHandle: (doc, handleIndex, anchor) =>
    moveBoxCorner(doc.anchors, handleIndex, anchor),
  describe: doc =>
    `Zone ${doc.anchors[0]?.price ?? '?'} to ${doc.anchors[1]?.price ?? '?'}`,
};
