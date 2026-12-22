/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Price label: a bubble showing the price of one time/price
 * anchor, with a pointer at it.
 *
 * - Anchors: `[P]`.
 * - Drawing: the price (at the instrument's tick precision) in a bubble
 *   above and right of P, filled with `style.fill_color` (else the stroke
 *   colour), text in `style.text_color` at `style.font_size` (default 12),
 *   bold and italic from `props.bold` / `props.italic`.
 * - Hit-testing: the handle, then the bubble.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {
  anchorPoints,
  drawHandles,
  formatPrice,
  hitHandles,
  pointInRect,
  type Point,
  type Rect,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Font size of a new price label, in CSS pixels. */
const DEFAULT_SIZE = 12;

/**
 * Returns the bubble's box for a label text.
 * @param doc Drawing (font size).
 * @param p The anchor, in CSS pixels.
 * @param width Text width in CSS pixels.
 * @return Box in CSS pixels, 10 px right of and above the anchor.
 */
export function labelRect(doc: DrawingDocument, p: Point, width: number): Rect {
  const size = doc.style.font_size ?? DEFAULT_SIZE;
  const height = size + 10;
  return {x: p.x + 10, y: p.y - 10 - height, width: width + 12, height};
}

/**
 * Returns the label's text.
 * @param doc Drawing.
 * @param tickSize Tick size of the instrument, or null.
 * @return The anchor's price at the tick's precision.
 */
function labelText(doc: DrawingDocument, tickSize: string | null): string {
  const anchor = doc.anchors[0];
  if (!anchor) return '';
  try {
    return formatPrice(anchor.price, tickSize);
  } catch {
    return anchor.price;
  }
}

/** Price label tool. */
export const priceLabelTool: ToolPlugin = {
  manifest: {
    id: 'price-label',
    version: 1,
    get displayName() {
      return translate('Price label', 'packages');
    },
    group: 'annotation',
    icon: 'arrow-right-from-line',
    anchorCount: 1,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 1,
    line_style: 'solid',
    text_color: '#ffffff',
    font_size: DEFAULT_SIZE,
  }),
  render(ctx, doc, transform, state) {
    const [p] = anchorPoints(transform, doc) ?? [];
    if (!p) return;
    const props = (doc.props ?? {}) as Record<string, unknown>;
    const size = doc.style.font_size ?? DEFAULT_SIZE;
    const text = labelText(doc, state.tickSize);
    ctx.save();
    ctx.setLineDash([]);
    ctx.globalAlpha = state.preview ? 0.8 : 1;
    ctx.font = `${props.italic === true ? 'italic ' : ''}${props.bold === true ? 'bold ' : ''}${size}px ${state.palette.fontFamily}`;
    const rect = labelRect(doc, p, ctx.measureText(text).width);
    ctx.fillStyle = doc.style.fill_color ?? doc.style.color;
    ctx.beginPath();
    ctx.moveTo(p.x, p.y);
    ctx.lineTo(rect.x, rect.y + rect.height - 4);
    ctx.lineTo(rect.x + 8, rect.y + rect.height);
    ctx.closePath();
    ctx.fill();
    ctx.beginPath();
    ctx.roundRect(rect.x, rect.y, rect.width, rect.height, 3);
    ctx.fill();
    ctx.fillStyle = doc.style.text_color ?? '#ffffff';
    ctx.textBaseline = 'middle';
    ctx.fillText(text, rect.x + 6, rect.y + rect.height / 2);
    ctx.restore();
    drawHandles(ctx, [p], state);
  },
  hitTest(doc, transform, point, tolerance) {
    const [p] = anchorPoints(transform, doc) ?? [];
    if (!p) return null;
    const size = doc.style.font_size ?? DEFAULT_SIZE;
    // Estimates the text at 0.6 em per character (no context here).
    const width = labelText(doc, null).length * size * 0.6;
    return (
      hitHandles([p], point, tolerance) ??
      (pointInRect(point, labelRect(doc, p, width), tolerance)
        ? {part: 'body'}
        : null)
    );
  },
  describe: doc => `Price label at ${doc.anchors[0]?.price ?? '?'}`,
};
