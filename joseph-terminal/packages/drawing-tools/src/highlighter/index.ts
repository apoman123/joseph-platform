/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Highlighter: a wide, see-through freehand stroke recorded
 * while the pointer is held down (at most 64 time/price anchors).
 *
 * - Drawing: the stroke at 35 % opacity (or the colour's own alpha when it
 *   has one), 20 px wide by default, with round caps and joins.
 * - Hit-testing: the stroke's ends, then within half the stroke width of
 *   any segment.
 * - Handles: the first and last points.
 */

import {
  MAX_ANCHORS,
  anchorPoints,
  applyStroke,
  distanceToSegment,
  drawHandles,
  hitHandles,
  strokePath,
  type Point,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Opacity of a highlighter stroke whose colour has no alpha. */
export const HIGHLIGHT_ALPHA = 0.35;

/** Highlighter tool. */
export const highlighterTool: ToolPlugin = {
  manifest: {
    id: 'highlighter',
    version: 1,
    get displayName() {
      return translate('Highlighter', 'packages');
    },
    group: 'annotation',
    icon: 'brush',
    anchorCount: 2,
    creation: 'freehand',
    maxAnchors: MAX_ANCHORS,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 20,
    line_style: 'solid',
  }),
  render(ctx, doc, transform, state) {
    const points = anchorPoints(transform, doc) ?? [];
    if (points.length < 2) return;
    applyStroke(ctx, doc.style, state);
    // `#rrggbbaa` colours carry their own alpha; plain ones are see-through.
    ctx.globalAlpha =
      (doc.style.color.length > 7 ? 1 : HIGHLIGHT_ALPHA) *
      (state.preview ? 0.8 : 1);
    ctx.lineJoin = 'round';
    ctx.lineCap = 'round';
    strokePath(ctx, points);
    const ends = [points[0], points.at(-1)].filter(
      (p): p is Point => p !== undefined
    );
    drawHandles(ctx, ends, state);
  },
  hitTest(doc, transform, point, tolerance) {
    const points = anchorPoints(transform, doc) ?? [];
    if (points.length < 2) return null;
    const first = points[0];
    const last = points.at(-1);
    if (first && last) {
      const handle = hitHandles([first, last], point, tolerance);
      if (handle) {
        return {
          part: 'handle',
          handleIndex: handle.handleIndex === 0 ? 0 : points.length - 1,
        };
      }
    }
    const reach = Math.max(tolerance, doc.style.line_width / 2);
    for (let i = 1; i < points.length; i += 1) {
      const a = points[i - 1];
      const b = points[i];
      if (a && b && distanceToSegment(point, a, b) <= reach) {
        return {part: 'body'};
      }
    }
    return null;
  },
  describe: doc => `Highlight with ${doc.anchors.length} points`,
};
