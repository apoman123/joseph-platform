/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Andrews pitchfork.
 *
 * - Anchors: `[P1, P2, P3]`. P1 is the pivot; P2 and P3 are the reaction
 *   high and low (either order).
 * - Geometry (pixels): the median line runs from P1 through
 *   `M = midpoint(P2, P3)`; the upper and lower tines start at P2 and P3 and
 *   run parallel to the median. All three are rays clipped to the plot
 *   edge. P2 and P3 are joined by a segment.
 * - Hit-testing: handles first, then any tine or the P2-P3 segment, then the
 *   inside of the fork when it is filled.
 * - Handles: the three anchors (handle index = anchor index).
 * - Style options: color, width, dash, and `fill_color` between the outer
 *   tines (on by default; the style bar's Fill toggle turns it off).
 * - Variants (`props.fork`, as in the Rust drawing core): `original` starts
 *   the median at P1; `schiff` halfway in price between P1 and P2, at P1's
 *   time; `modified-schiff` halfway between P1 and P2 in time and price.
 *   The Schiff and modified Schiff tools store their own tool ids and
 *   default to their variant.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {
  anchorPoints,
  applyStroke,
  distanceToSegment,
  drawHandles,
  hitHandles,
  pointInPolygon,
  rayToEdge,
  strokePath,
  type Point,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Where the median line starts (`props.fork`). */
export type PitchforkVariant = 'original' | 'schiff' | 'modified-schiff';

/**
 * Reads a pitchfork's variant.
 * @param doc Drawing.
 * @param fallback Variant when `props.fork` is missing or unknown.
 * @return Variant.
 */
export function pitchforkVariant(
  doc: Pick<DrawingDocument, 'props'>,
  fallback: PitchforkVariant = 'original'
): PitchforkVariant {
  const fork = (doc.props as Record<string, unknown> | undefined)?.fork;
  return fork === 'original' || fork === 'schiff' || fork === 'modified-schiff'
    ? fork
    : fallback;
}

/**
 * Returns where the median line starts.
 * @param p1 Pivot, in CSS pixels.
 * @param p2 First reaction point, in CSS pixels.
 * @param variant Pitchfork variant.
 * @return Median origin in CSS pixels.
 */
export function medianOrigin(
  p1: Point,
  p2: Point,
  variant: PitchforkVariant
): Point {
  if (variant === 'schiff') return {x: p1.x, y: (p1.y + p2.y) / 2};
  if (variant === 'modified-schiff') {
    return {x: (p1.x + p2.x) / 2, y: (p1.y + p2.y) / 2};
  }
  return p1;
}

/** Pixel geometry of a complete pitchfork. */
export interface PitchforkGeometry {
  /** Median line from its origin to the plot edge. */
  median: [Point, Point];
  /** Tine from P2 to the plot edge. */
  upper: [Point, Point];
  /** Tine from P3 to the plot edge. */
  lower: [Point, Point];
  /** Fill polygon between the outer tines. */
  fill: Point[];
}

/**
 * Computes the median line and tines of a pitchfork.
 * @param p1 Median origin (the pivot of an Andrews pitchfork), in CSS
 *     pixels.
 * @param p2 First reaction point, in CSS pixels.
 * @param p3 Second reaction point, in CSS pixels.
 * @param width Plot width in CSS pixels (rays are clipped to it).
 * @param height Plot height in CSS pixels (rays are clipped to it).
 * @return Geometry in CSS pixels.
 */
export function pitchforkTines(
  p1: Point,
  p2: Point,
  p3: Point,
  width: number,
  height: number
): PitchforkGeometry {
  const mid = {x: (p2.x + p3.x) / 2, y: (p2.y + p3.y) / 2};
  const dx = mid.x - p1.x;
  const dy = mid.y - p1.y;
  const along = (origin: Point): [Point, Point] => [
    origin,
    rayToEdge(origin, {x: origin.x + dx, y: origin.y + dy}, width, height),
  ];
  const median = along(p1);
  const upper = along(p2);
  const lower = along(p3);
  const length = Math.hypot(dx, dy);
  // Extend both outer tines by the same amount so the fill is a band.
  const reach =
    length === 0
      ? 0
      : Math.max(
          Math.hypot(upper[1].x - p2.x, upper[1].y - p2.y),
          Math.hypot(lower[1].x - p3.x, lower[1].y - p3.y)
        ) / length;
  const fill = [
    p2,
    {x: p2.x + dx * reach, y: p2.y + dy * reach},
    {x: p3.x + dx * reach, y: p3.y + dy * reach},
    p3,
  ];
  return {median, upper, lower, fill};
}

/**
 * Builds the plugin of one pitchfork variant.
 * @param manifest Toolbar entry and stored tool id.
 * @param variant Variant when `props.fork` does not name one.
 * @param name Description prefix.
 * @return Tool plugin.
 */
function pitchforkPlugin(
  manifest: ToolPlugin['manifest'],
  variant: PitchforkVariant,
  name: string
): ToolPlugin {
  return {
    manifest,
    defaultStyle: palette => ({
      color: palette.user,
      line_width: 1,
      line_style: 'solid',
      // A hex alpha byte on the `#rrggbb` user color: 0x14, about 8 % opacity.
      fill_color: `${palette.user}14`,
    }),
    render(ctx, doc, transform, state) {
      const points = anchorPoints(transform, doc) ?? [];
      const [p1, p2, p3] = points;
      if (!p1 || !p2) return;
      applyStroke(ctx, doc.style, state);
      if (!p3) {
        strokePath(ctx, [p1, p2]);
        drawHandles(ctx, points, state);
        return;
      }
      const origin = medianOrigin(p1, p2, pitchforkVariant(doc, variant));
      const g = pitchforkTines(
        origin,
        p2,
        p3,
        transform.width,
        transform.height
      );
      if (doc.style.fill_color) {
        ctx.fillStyle = doc.style.fill_color;
        ctx.beginPath();
        g.fill.forEach((p, i) =>
          i === 0 ? void ctx.moveTo(p.x, p.y) : void ctx.lineTo(p.x, p.y)
        );
        ctx.closePath();
        ctx.fill();
      }
      strokePath(ctx, g.median);
      strokePath(ctx, g.upper);
      strokePath(ctx, g.lower);
      strokePath(ctx, [p2, p3]);
      if (origin !== p1) strokePath(ctx, [p1, p2]);
      drawHandles(ctx, [p1, p2, p3], state);
    },
    hitTest(doc, transform, point, tolerance) {
      const [p1, p2, p3] = anchorPoints(transform, doc) ?? [];
      if (!p1 || !p2 || !p3) return null;
      const handle = hitHandles([p1, p2, p3], point, tolerance);
      if (handle) return handle;
      const origin = medianOrigin(p1, p2, pitchforkVariant(doc, variant));
      const g = pitchforkTines(
        origin,
        p2,
        p3,
        transform.width,
        transform.height
      );
      const lines: Array<[Point, Point]> = [
        g.median,
        g.upper,
        g.lower,
        [p2, p3],
      ];
      if (lines.some(([a, b]) => distanceToSegment(point, a, b) <= tolerance)) {
        return {part: 'body'};
      }
      return doc.style.fill_color && pointInPolygon(point, g.fill)
        ? {part: 'body'}
        : null;
    },
    describe: doc => `${name} from ${doc.anchors[0]?.price ?? '?'}`,
  };
}

/** Andrews pitchfork tool (`props.fork` picks the variant). */
export const pitchforkTool: ToolPlugin = pitchforkPlugin(
  {
    id: 'pitchfork',
    version: 1,
    get displayName() {
      return translate('Andrews pitchfork', 'packages');
    },
    group: 'lines',
    icon: 'git-fork',
    anchorCount: 3,
  },
  'original',
  'Andrews pitchfork'
);

/** Schiff pitchfork tool. */
export const schiffPitchforkTool: ToolPlugin = pitchforkPlugin(
  {
    id: 'schiff-pitchfork',
    version: 1,
    get displayName() {
      return translate('Schiff pitchfork', 'packages');
    },
    group: 'lines',
    icon: 'git-fork',
    anchorCount: 3,
  },
  'schiff',
  'Schiff pitchfork'
);

/** Modified Schiff pitchfork tool. */
export const modifiedSchiffPitchforkTool: ToolPlugin = pitchforkPlugin(
  {
    id: 'modified-schiff-pitchfork',
    version: 1,
    get displayName() {
      return translate('Modified Schiff pitchfork', 'packages');
    },
    group: 'lines',
    icon: 'git-fork',
    anchorCount: 3,
  },
  'modified-schiff',
  'Modified Schiff pitchfork'
);
