/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Elliott triangle wave (A-B-C-D-E).
 *
 * - Anchors: six, placed in order: the origin (0) and the ends of waves
 *   (A) to (E) (time/price), as the reference package stores them.
 * - Geometry: a zig-zag through the anchors with the wave labels, each
 *   placed above a local high or below a local low, and the triangle's two
 *   dashed boundaries, from (A) through (C) and from (B) through (D), drawn
 *   to the latest wave's time.
 * - Hit-testing: handles first, then any wave segment or boundary.
 * - Handles: the six anchors (handle index = anchor index).
 * - Style options: color, width, dash and labels. No fill.
 */

import {
  createPatternTool,
  type PatternSpec,
  type Point,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/**
 * Returns the triangle's boundary through two anchors, drawn to an x.
 * @param from First anchor, in CSS pixels.
 * @param through Second anchor, in CSS pixels.
 * @param endX X the boundary runs to, in CSS pixels.
 * @return Segment; `[from, through]` when the boundary is vertical.
 */
function boundary(from: Point, through: Point, endX: number): Point[] {
  const dx = through.x - from.x;
  if (dx === 0) return [from, through];
  const slope = (through.y - from.y) / dx;
  return [from, {x: endX, y: from.y + slope * (endX - from.x)}];
}

/** Pattern geometry: wave labels and the triangle's boundaries. */
export const ELLIOTT_TRIANGLE_SPEC: PatternSpec = {
  labels: ['(0)', '(A)', '(B)', '(C)', '(D)', '(E)'],
  guides: points => {
    const [, a, b, c, d, e] = points;
    if (!a || !b || !c || !d || !e) return [];
    const endX = Math.max(a.x, b.x, c.x, d.x, e.x);
    return [
      {points: boundary(a, c, endX), dashed: true},
      {points: boundary(b, d, endX), dashed: true},
    ];
  },
  describe: anchors =>
    `Triangle waves (A) to (E), ${anchors[1]?.price ?? '?'} to ${anchors[5]?.price ?? '?'}`,
};

/** Elliott triangle wave tool. */
export const elliottTriangleTool = createPatternTool(
  {
    id: 'elliott-triangle',
    version: 1,
    get displayName() {
      return translate('Elliott triangle wave', 'packages');
    },
    group: 'patterns',
    icon: 'triangle',
    anchorCount: 6,
  },
  ELLIOTT_TRIANGLE_SPEC
);
