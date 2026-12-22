/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Arrow marks: a filled arrow pointing up at a spot from
 * below (`arrow-mark-up`) or down at it from above (`arrow-mark-down`),
 * with optional text past the arrow's tail.
 *
 * - Anchors: `[P]`, the arrow's tip.
 * - Drawing: a 14 px wide, 22 px long arrow in `style.color`; the text in
 *   `style.text_color` (else the arrow's colour) at `style.font_size`
 *   (default 14), bold and italic from `props.bold` / `props.italic`.
 * - Hit-testing: the handle, then the arrow's box and the text.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {
  anchorPoints,
  drawHandles,
  hitHandles,
  pointInRect,
  type Point,
  type Rect,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Arrow width in CSS pixels. */
const WIDTH = 14;

/** Arrow length in CSS pixels. */
const LENGTH = 22;

/** Font size of new arrow-mark text, in CSS pixels. */
const DEFAULT_SIZE = 14;

/**
 * Returns the outline of an arrow mark.
 * @param tip The tip, in CSS pixels.
 * @param up Whether it points up (it then hangs below the tip).
 * @return Polygon in CSS pixels.
 */
export function arrowMark(tip: Point, up: boolean): Point[] {
  const s = up ? 1 : -1;
  const head = 9 * s;
  const shaft = 4;
  return [
    tip,
    {x: tip.x + WIDTH / 2, y: tip.y + head},
    {x: tip.x + shaft, y: tip.y + head},
    {x: tip.x + shaft, y: tip.y + LENGTH * s},
    {x: tip.x - shaft, y: tip.y + LENGTH * s},
    {x: tip.x - shaft, y: tip.y + head},
    {x: tip.x - WIDTH / 2, y: tip.y + head},
  ];
}

/**
 * Returns the box of an arrow mark and its text.
 * @param doc Drawing (text and font size).
 * @param tip The tip, in CSS pixels.
 * @param up Whether it points up.
 * @return Box in CSS pixels.
 */
function markRect(doc: DrawingDocument, tip: Point, up: boolean): Rect {
  const size = doc.style.font_size ?? DEFAULT_SIZE;
  const text = doc.text ?? '';
  const textWidth = text.length * size * 0.6;
  const height = LENGTH + (text ? size + 6 : 0);
  const width = Math.max(WIDTH, textWidth);
  return {
    x: tip.x - width / 2,
    y: up ? tip.y : tip.y - height,
    width,
    height,
  };
}

/**
 * Builds an arrow-mark plugin.
 * @param manifest Toolbar entry and stored tool id.
 * @param up Whether the arrow points up.
 * @return Tool plugin.
 */
function markPlugin(manifest: ToolPlugin['manifest'], up: boolean): ToolPlugin {
  return {
    manifest,
    defaultStyle: palette => ({
      color: palette.user,
      line_width: 1,
      line_style: 'solid',
      font_size: DEFAULT_SIZE,
    }),
    render(ctx, doc, transform, state) {
      const [tip] = anchorPoints(transform, doc) ?? [];
      if (!tip) return;
      ctx.save();
      ctx.setLineDash([]);
      ctx.globalAlpha = state.preview ? 0.8 : 1;
      ctx.fillStyle = doc.style.color;
      ctx.beginPath();
      arrowMark(tip, up).forEach((p, i) =>
        i === 0 ? void ctx.moveTo(p.x, p.y) : void ctx.lineTo(p.x, p.y)
      );
      ctx.closePath();
      ctx.fill();
      const text = doc.text ?? '';
      if (text) {
        const props = (doc.props ?? {}) as Record<string, unknown>;
        const size = doc.style.font_size ?? DEFAULT_SIZE;
        ctx.font = `${props.italic === true ? 'italic ' : ''}${props.bold === true ? 'bold ' : ''}${size}px ${state.palette.fontFamily}`;
        ctx.fillStyle = doc.style.text_color ?? doc.style.color;
        ctx.textAlign = 'center';
        ctx.textBaseline = up ? 'top' : 'bottom';
        ctx.fillText(text, tip.x, tip.y + (LENGTH + 4) * (up ? 1 : -1));
      }
      ctx.restore();
      drawHandles(ctx, [tip], state);
    },
    hitTest(doc, transform, point, tolerance) {
      const [tip] = anchorPoints(transform, doc) ?? [];
      if (!tip) return null;
      return (
        hitHandles([tip], point, tolerance) ??
        (pointInRect(point, markRect(doc, tip, up), tolerance)
          ? {part: 'body'}
          : null)
      );
    },
    describe: doc =>
      `${manifest.displayName} at ${doc.anchors[0]?.price ?? '?'}${doc.text ? `: ${doc.text}` : ''}`,
  };
}

/** Arrow mark up tool. */
export const arrowMarkUpTool: ToolPlugin = markPlugin(
  {
    id: 'arrow-mark-up',
    version: 1,
    get displayName() {
      return translate('Arrow mark up', 'packages');
    },
    group: 'annotation',
    icon: 'arrow-up-right',
    anchorCount: 1,
  },
  true
);

/** Arrow mark down tool. */
export const arrowMarkDownTool: ToolPlugin = markPlugin(
  {
    id: 'arrow-mark-down',
    version: 1,
    get displayName() {
      return translate('Arrow mark down', 'packages');
    },
    group: 'annotation',
    icon: 'arrow-down-right',
    anchorCount: 1,
  },
  false
);
