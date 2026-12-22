/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Callout: text in a bubble with a pointer at a spot.
 *
 * - Anchors: `[spot, bubble]`, as the reference package stores them: the
 *   pointer's tip, then the bubble's top-left corner.
 * - Drawing: a rounded bubble filled with `style.fill_color` (else the
 *   stroke colour) and outlined in `style.color`, a pointer from the bubble
 *   to the spot, and the text in `style.text_color` at `style.font_size`
 *   (default 14), bold and italic from `props.bold` / `props.italic`,
 *   aligned by `props.text_align` (`left`, `center` or `right`).
 * - Hit-testing: handles, then the bubble.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {
  anchorPoints,
  drawHandles,
  hitHandles,
  pointInRect,
  type Point,
  type Rect,
  type RenderState,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Font size of a new callout, in CSS pixels. */
const DEFAULT_SIZE = 14;

/** Padding inside the bubble, in CSS pixels. */
const PADDING = 8;

/** Text of a new callout. */
export const CALLOUT_TEXT = 'Callout';

/**
 * Returns the CSS font of a text drawing.
 * @param doc Drawing.
 * @param state Render state (font family).
 * @return CSS font shorthand.
 */
function fontOf(doc: DrawingDocument, state: RenderState): string {
  const props = (doc.props ?? {}) as Record<string, unknown>;
  const size = doc.style.font_size ?? DEFAULT_SIZE;
  return `${props.italic === true ? 'italic ' : ''}${props.bold === true ? 'bold ' : ''}${size}px ${state.palette.fontFamily}`;
}

/**
 * Returns the bubble's box, estimating the text width at 0.6 em per
 * character (used where no canvas context is at hand).
 * @param doc Drawing.
 * @param corner The bubble's top-left corner, in CSS pixels.
 * @param measure Measures a line's width in CSS pixels.
 * @return Box in CSS pixels.
 */
export function bubbleRect(
  doc: DrawingDocument,
  corner: Point,
  measure?: (line: string) => number
): Rect {
  const size = doc.style.font_size ?? DEFAULT_SIZE;
  const lines = (doc.text ?? '').split('\n');
  const width = Math.max(
    ...lines.map(line => measure?.(line) ?? line.length * size * 0.6),
    size
  );
  return {
    x: corner.x,
    y: corner.y,
    width: width + PADDING * 2,
    height: lines.length * (size + 4) + PADDING * 2 - 4,
  };
}

/** Callout tool. */
export const calloutTool: ToolPlugin = {
  manifest: {
    id: 'callout',
    version: 1,
    get displayName() {
      return translate('Callout', 'packages');
    },
    group: 'annotation',
    icon: 'info',
    anchorCount: 2,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 1,
    line_style: 'solid',
    // A hex alpha byte on the `#rrggbb` user color: 0xcc, 80 % opacity.
    fill_color: `${palette.user}cc`,
    text_color: '#ffffff',
    font_size: DEFAULT_SIZE,
  }),
  defaultText: () => CALLOUT_TEXT,
  render(ctx, doc, transform, state) {
    const [spot, corner] = anchorPoints(transform, doc) ?? [];
    if (!spot || !corner) return;
    ctx.save();
    ctx.setLineDash([]);
    ctx.globalAlpha = state.preview ? 0.8 : 1;
    ctx.font = fontOf(doc, state);
    const rect = bubbleRect(doc, corner, line => ctx.measureText(line).width);
    const fill = doc.style.fill_color ?? doc.style.color;
    // The pointer leaves the bubble's nearer side, 12 px wide.
    const middle = {x: rect.x + rect.width / 2, y: rect.y + rect.height / 2};
    const half = 6;
    const vertical =
      Math.abs(spot.y - middle.y) * rect.width >
      Math.abs(spot.x - middle.x) * rect.height;
    const base: [Point, Point] = vertical
      ? [
          {x: middle.x - half, y: middle.y},
          {x: middle.x + half, y: middle.y},
        ]
      : [
          {x: middle.x, y: middle.y - half},
          {x: middle.x, y: middle.y + half},
        ];
    ctx.fillStyle = fill;
    ctx.strokeStyle = doc.style.color;
    ctx.lineWidth = doc.style.line_width;
    ctx.beginPath();
    ctx.moveTo(base[0].x, base[0].y);
    ctx.lineTo(spot.x, spot.y);
    ctx.lineTo(base[1].x, base[1].y);
    ctx.closePath();
    ctx.fill();
    ctx.beginPath();
    ctx.roundRect(rect.x, rect.y, rect.width, rect.height, 4);
    ctx.fill();
    ctx.stroke();
    const props = (doc.props ?? {}) as Record<string, unknown>;
    const align =
      props.text_align === 'center' || props.text_align === 'right'
        ? props.text_align
        : 'left';
    const size = doc.style.font_size ?? DEFAULT_SIZE;
    ctx.fillStyle = doc.style.text_color ?? '#ffffff';
    ctx.textBaseline = 'top';
    ctx.textAlign = align;
    const x =
      align === 'left'
        ? rect.x + PADDING
        : align === 'center'
          ? rect.x + rect.width / 2
          : rect.x + rect.width - PADDING;
    (doc.text ?? '')
      .split('\n')
      .forEach(
        (line, i) =>
          void ctx.fillText(line, x, rect.y + PADDING + i * (size + 4))
      );
    ctx.restore();
    drawHandles(ctx, [spot, corner], state);
  },
  hitTest(doc, transform, point, tolerance) {
    const [spot, corner] = anchorPoints(transform, doc) ?? [];
    if (!spot || !corner) return null;
    return (
      hitHandles([spot, corner], point, tolerance) ??
      (pointInRect(point, bubbleRect(doc, corner), tolerance)
        ? {part: 'body'}
        : null)
    );
  },
  describe: doc => `Callout: ${doc.text ?? ''}`,
};
