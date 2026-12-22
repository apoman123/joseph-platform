/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Flat top/bottom: a trend line and a flat line over the same
 * span, with the band between them filled.
 *
 * - Anchors: `[A, B, C]` as the reference package stores them. A and B
 *   are the trend line's ends; only C's price is used: the flat line runs
 *   at it from A's time to B's time (C keeps the time it was clicked at).
 * - Handles: A, B, and the flat line's end under B (it moves C).
 * - Hit-testing: handles, either line, then the filled band.
 * - Style options: color, width, dash; `fill_color` for the band (null
 *   turns it off); `extend_left` / `extend_right` extend both lines.
 */

import {
  anchorPoints,
  applyStroke,
  distanceToSegment,
  drawHandles,
  extendSegment,
  hitHandles,
  pointInPolygon,
  strokePath,
  type Point,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Pixel geometry of a flat top/bottom. */
export interface FlatGeometry {
  /** Trend line, possibly extended. */
  trend: [Point, Point];
  /** Flat line, possibly extended. */
  flat: [Point, Point];
  /** Handles: A, B and the flat line's end under B. */
  handles: [Point, Point, Point];
}

/**
 * Computes the lines of a flat top/bottom.
 * @param a Trend line start, in CSS pixels.
 * @param b Trend line end, in CSS pixels.
 * @param c Any point at the flat price, in CSS pixels.
 * @param width Plot width in CSS pixels.
 * @param extendLeft Whether both lines extend to the left edge.
 * @param extendRight Whether both lines extend to the right edge.
 * @return Geometry in CSS pixels.
 */
export function flatGeometry(
  a: Point,
  b: Point,
  c: Point,
  width: number,
  extendLeft: boolean,
  extendRight: boolean
): FlatGeometry {
  const fa = {x: a.x, y: c.y};
  const fb = {x: b.x, y: c.y};
  return {
    trend: extendSegment(a, b, width, extendLeft, extendRight),
    flat: extendSegment(fa, fb, width, extendLeft, extendRight),
    handles: [a, b, fb],
  };
}

/** Flat top/bottom tool. */
export const flatTopBottomTool: ToolPlugin = {
  manifest: {
    id: 'flat-top-bottom',
    version: 1,
    get displayName() {
      return translate('Flat top/bottom', 'packages');
    },
    group: 'lines',
    icon: 'trending-up-down',
    anchorCount: 3,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 2,
    line_style: 'solid',
    // A hex alpha byte on the `#rrggbb` user color: 0x22, about 13 %.
    fill_color: `${palette.user}22`,
    extend_left: false,
    extend_right: false,
  }),
  render(ctx, doc, transform, state) {
    const points = anchorPoints(transform, doc) ?? [];
    const [a, b, c] = points;
    if (!a || !b) return;
    applyStroke(ctx, doc.style, state);
    if (!c) {
      strokePath(ctx, [a, b]);
      drawHandles(ctx, points, state);
      return;
    }
    const g = flatGeometry(
      a,
      b,
      c,
      transform.width,
      doc.style.extend_left === true,
      doc.style.extend_right === true
    );
    if (doc.style.fill_color) {
      ctx.fillStyle = doc.style.fill_color;
      ctx.beginPath();
      [g.trend[0], g.trend[1], g.flat[1], g.flat[0]].forEach((p, i) =>
        i === 0 ? void ctx.moveTo(p.x, p.y) : void ctx.lineTo(p.x, p.y)
      );
      ctx.closePath();
      ctx.fill();
    }
    strokePath(ctx, g.trend);
    strokePath(ctx, g.flat);
    drawHandles(ctx, g.handles, state);
  },
  hitTest(doc, transform, point, tolerance) {
    const [a, b, c] = anchorPoints(transform, doc) ?? [];
    if (!a || !b || !c) return null;
    const g = flatGeometry(
      a,
      b,
      c,
      transform.width,
      doc.style.extend_left === true,
      doc.style.extend_right === true
    );
    const handle = hitHandles(g.handles, point, tolerance);
    if (handle) return handle;
    if (
      distanceToSegment(point, g.trend[0], g.trend[1]) <= tolerance ||
      distanceToSegment(point, g.flat[0], g.flat[1]) <= tolerance
    ) {
      return {part: 'body'};
    }
    return doc.style.fill_color &&
      pointInPolygon(point, [g.trend[0], g.trend[1], g.flat[1], g.flat[0]])
      ? {part: 'body'}
      : null;
  },
  describe: doc =>
    `Flat top/bottom at ${doc.anchors[2]?.price ?? '?'} under ${doc.anchors[0]?.price ?? '?'} to ${doc.anchors[1]?.price ?? '?'}`,
};
