/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Canvas primitives of script outputs (Pine and Python): plot
 * markers, label bubbles, text blocks, line segments with extensions and
 * arrowheads, curved polylines and tables anchored to a pane.
 *
 * Renderer-agnostic and free of contract types: callers pass plain pixel
 * coordinates, sizes and colors already validated with `scriptColor`, so the
 * primitives never read untrusted structures. Geometry follows TradingView:
 * label pointers touch their anchor, shapes keep their size in pixels and
 * tables are laid out in the pane's own pixels.
 */

/** A rectangle in CSS pixels. */
export interface PaintRect {
  /** Left edge. */
  x: number;
  /** Top edge. */
  y: number;
  /** Width. */
  width: number;
  /** Height. */
  height: number;
}

/** A point in CSS pixels. */
export interface PaintPoint {
  /** X. */
  x: number;
  /** Y. */
  y: number;
}

/** Text size in pixels of each Pine `size.*` name. */
export const SCRIPT_TEXT_SIZES: Readonly<Record<string, number>> = {
  auto: 12,
  tiny: 8,
  small: 10,
  normal: 12,
  large: 16,
  huge: 24,
};

/** Shape size in pixels of each Pine `size.*` name (plotshape, label). */
export const SCRIPT_SHAPE_SIZES: Readonly<Record<string, number>> = {
  auto: 10,
  tiny: 6,
  small: 9,
  normal: 14,
  large: 20,
  huge: 30,
};

/** Longest text a primitive paints, in characters. */
const MAX_TEXT = 4096;

/** Most lines of one text block. */
const MAX_LINES = 64;

/** Inner padding of label bubbles and table cells, in pixels. */
const PADDING = 4;

/** Length of a label bubble's pointer, in pixels. */
const POINTER = 6;

/**
 * Validates an untrusted script color.
 * @param value Color from a script result.
 * @return The color as `#rgb`, `#rrggbb` or `#rrggbbaa`, or null when it is
 *     not a literal hex color or is fully transparent.
 */
export function scriptColor(value: unknown): string | null {
  if (
    typeof value !== 'string' ||
    !/^#(?:[0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(value)
  ) {
    return null;
  }
  return value.length === 9 && value.slice(7).toLowerCase() === '00'
    ? null
    : value;
}

/**
 * Returns the alpha of a validated color.
 * @param color `#rgb`, `#rrggbb` or `#rrggbbaa`.
 * @return Alpha from 0 to 1.
 */
export function colorAlpha(color: string): number {
  return color.length === 9 ? Number.parseInt(color.slice(7), 16) / 255 : 1;
}

/**
 * Returns a color with its alpha scaled, for area fills of a plot color.
 * @param color Validated color.
 * @param factor Alpha factor from 0 to 1.
 * @return `#rrggbbaa`.
 */
export function scaleAlpha(color: string, factor: number): string {
  const six =
    color.length === 4
      ? `#${color[1]}${color[1]}${color[2]}${color[2]}${color[3]}${color[3]}`
      : color.slice(0, 7);
  const alpha = Math.round(
    Math.min(1, Math.max(0, colorAlpha(color) * factor)) * 255
  );
  return `${six}${alpha.toString(16).padStart(2, '0')}`;
}

/**
 * Returns the pixel size of a Pine size name or number.
 * @param size `tiny`…`huge`, `auto`, or a number of points.
 * @param table Sizes by name.
 * @return Pixels from 4 to 96.
 */
export function textSizePx(
  size: unknown,
  table: Readonly<Record<string, number>> = SCRIPT_TEXT_SIZES
): number {
  if (typeof size === 'number' && Number.isFinite(size)) {
    return Math.min(96, Math.max(4, size));
  }
  if (typeof size === 'string') {
    const named = table[size];
    if (named !== undefined) return named;
    const points = Number(size);
    if (size.trim() !== '' && Number.isFinite(points)) {
      return Math.min(96, Math.max(4, points));
    }
  }
  return table['normal'] ?? 12;
}

/**
 * Returns the dash pattern of a line style.
 * @param style `solid`, `dashed`, `dotted` (arrow styles are solid).
 * @param width Line width; dashes grow with it.
 * @return Dash segments for `setLineDash`.
 */
export function dashFor(style: unknown, width = 1): number[] {
  const w = Math.max(1, width);
  if (style === 'dotted') return [w, 2 * w];
  if (style === 'dashed') return [4 * w, 3 * w];
  return [];
}

/**
 * Returns a canvas font.
 * @param size Pixels.
 * @param formatting `bold`, `italic`, `bold_italic` (or both), or none.
 * @param family `monospace` or the default family.
 * @return CSS font shorthand.
 */
export function scriptFont(
  size: number,
  formatting: unknown = 'none',
  family: unknown = 'default'
): string {
  const text = typeof formatting === 'string' ? formatting : '';
  const italic = text.includes('italic') ? 'italic ' : '';
  const bold = text.includes('bold') ? 'bold ' : '';
  const face =
    family === 'monospace'
      ? 'monospace'
      : '-apple-system, BlinkMacSystemFont, "Trebuchet MS", Roboto, sans-serif';
  return `${italic}${bold}${size}px ${face}`;
}

/**
 * Splits untrusted text into bounded lines.
 * @param value Text.
 * @return Lines (empty for no text).
 */
export function textLines(value: unknown): string[] {
  if (typeof value !== 'string' && typeof value !== 'number') return [];
  const text = String(value).slice(0, MAX_TEXT);
  if (text === '') return [];
  return text.split('\n').slice(0, MAX_LINES);
}

/** Options of a text block. */
export interface TextBlockOptions {
  /** Font size in pixels. */
  size: number;
  /** Text color. */
  color: string;
  /** Horizontal alignment of the lines and of the block on `x`. */
  align: 'left' | 'center' | 'right';
  /** Vertical alignment of the block on `y`. */
  baseline: 'top' | 'middle' | 'bottom';
  /** Formatting (`bold`, `italic`). */
  formatting?: unknown;
  /** Font family (`monospace` or default). */
  family?: unknown;
  /** Outline color (label `text_outline`), or null. */
  outline?: string | null;
}

/**
 * Measures a text block.
 * @param ctx Canvas context.
 * @param lines Lines.
 * @param options Font size, formatting and family.
 * @return Width and height in pixels.
 */
export function measureText(
  ctx: CanvasRenderingContext2D,
  lines: readonly string[],
  options: Pick<TextBlockOptions, 'size' | 'formatting' | 'family'>
): {width: number; height: number} {
  ctx.font = scriptFont(options.size, options.formatting, options.family);
  let width = 0;
  for (const line of lines) {
    const measured = ctx.measureText(line).width;
    width = Math.max(width, Number.isFinite(measured) ? measured : 0);
  }
  return {width, height: lines.length * Math.round(options.size * 1.25)};
}

/**
 * Paints lines of text aligned on a point.
 * @param ctx Canvas context.
 * @param lines Lines.
 * @param at Anchor point of the block.
 * @param options Font, color and alignment.
 * @return The block's rectangle.
 */
export function paintTextBlock(
  ctx: CanvasRenderingContext2D,
  lines: readonly string[],
  at: PaintPoint,
  options: TextBlockOptions
): PaintRect {
  const {width, height} = measureText(ctx, lines, options);
  const lineHeight = Math.round(options.size * 1.25);
  const left =
    options.align === 'left'
      ? at.x
      : options.align === 'right'
        ? at.x - width
        : at.x - width / 2;
  const top =
    options.baseline === 'top'
      ? at.y
      : options.baseline === 'bottom'
        ? at.y - height
        : at.y - height / 2;
  ctx.textBaseline = 'middle';
  ctx.textAlign = options.align;
  ctx.fillStyle = options.color;
  lines.forEach((line, index) => {
    const y = top + index * lineHeight + lineHeight / 2;
    if (options.outline) {
      ctx.strokeStyle = options.outline;
      ctx.lineWidth = 3;
      ctx.setLineDash([]);
      ctx.strokeText(line, at.x, y);
    }
    ctx.fillText(line, at.x, y);
  });
  ctx.textAlign = 'left';
  return {x: left, y: top, width, height};
}

/**
 * Traces and fills a marker shape centered on a point.
 * @param ctx Canvas context.
 * @param shape Shape name: `triangle_up`, `triangle_down`, `arrow_up`,
 *     `arrow_down`, `circle`, `cross`, `xcross`, `diamond`, `square`,
 *     `label_up`, `label_down`, `flag` (Pine names without underscores are
 *     accepted too).
 * @param at Center.
 * @param size Size in pixels.
 * @param color Fill (and stroke) color.
 * @return The shape's rectangle.
 */
export function paintMarker(
  ctx: CanvasRenderingContext2D,
  shape: string,
  at: PaintPoint,
  size: number,
  color: string
): PaintRect {
  const half = Math.max(2, size / 2);
  const {x, y} = at;
  ctx.fillStyle = color;
  ctx.strokeStyle = color;
  ctx.setLineDash([]);
  ctx.lineWidth = Math.max(1, size / 7);
  ctx.beginPath();
  switch (shape.replace('_', '')) {
    case 'triangleup':
      ctx.moveTo(x, y - half);
      ctx.lineTo(x + half, y + half);
      ctx.lineTo(x - half, y + half);
      ctx.closePath();
      ctx.fill();
      break;
    case 'triangledown':
      ctx.moveTo(x, y + half);
      ctx.lineTo(x + half, y - half);
      ctx.lineTo(x - half, y - half);
      ctx.closePath();
      ctx.fill();
      break;
    case 'arrowup':
    case 'arrowdown': {
      const sign = shape.endsWith('up') ? 1 : -1;
      const head = y - sign * half;
      ctx.moveTo(x, head);
      ctx.lineTo(x + half * 0.8, head + sign * half * 0.9);
      ctx.lineTo(x + half * 0.3, head + sign * half * 0.9);
      ctx.lineTo(x + half * 0.3, y + sign * half);
      ctx.lineTo(x - half * 0.3, y + sign * half);
      ctx.lineTo(x - half * 0.3, head + sign * half * 0.9);
      ctx.lineTo(x - half * 0.8, head + sign * half * 0.9);
      ctx.closePath();
      ctx.fill();
      break;
    }
    case 'cross':
      ctx.moveTo(x - half, y);
      ctx.lineTo(x + half, y);
      ctx.moveTo(x, y - half);
      ctx.lineTo(x, y + half);
      ctx.stroke();
      break;
    case 'xcross':
      ctx.moveTo(x - half, y - half);
      ctx.lineTo(x + half, y + half);
      ctx.moveTo(x + half, y - half);
      ctx.lineTo(x - half, y + half);
      ctx.stroke();
      break;
    case 'diamond':
      ctx.moveTo(x, y - half);
      ctx.lineTo(x + half, y);
      ctx.lineTo(x, y + half);
      ctx.lineTo(x - half, y);
      ctx.closePath();
      ctx.fill();
      break;
    case 'square':
      ctx.rect(x - half, y - half, half * 2, half * 2);
      ctx.fill();
      break;
    case 'labelup':
    case 'labeldown': {
      const sign = shape.endsWith('up') ? 1 : -1;
      const tip = y - sign * half;
      ctx.moveTo(x, tip);
      ctx.lineTo(x + half * 0.4, tip + sign * half * 0.5);
      ctx.lineTo(x + half, tip + sign * half * 0.5);
      ctx.lineTo(x + half, y + sign * half);
      ctx.lineTo(x - half, y + sign * half);
      ctx.lineTo(x - half, tip + sign * half * 0.5);
      ctx.lineTo(x - half * 0.4, tip + sign * half * 0.5);
      ctx.closePath();
      ctx.fill();
      break;
    }
    case 'flag':
      ctx.moveTo(x - half * 0.7, y + half);
      ctx.lineTo(x - half * 0.7, y - half);
      ctx.lineTo(x + half, y - half * 0.6);
      ctx.lineTo(x - half * 0.7, y - half * 0.1);
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
      break;
    default:
      ctx.arc(x, y, half, 0, Math.PI * 2);
      ctx.fill();
      break;
  }
  return {x: x - half, y: y - half, width: half * 2, height: half * 2};
}

/** A label as TradingView draws it. */
export interface LabelPaint {
  /** Anchor point. */
  at: PaintPoint;
  /** Lines of text. */
  lines: readonly string[];
  /** Style without the `label.style_` prefix, e.g. `label_down`. */
  style: string;
  /** Bubble or shape color, or null for none. */
  color: string | null;
  /** Text color. */
  textColor: string;
  /** Text size in pixels. */
  size: number;
  /** Shape size in pixels (shape styles). */
  shapeSize: number;
  /** Alignment of the lines inside the bubble. */
  textAlign: 'left' | 'center' | 'right';
  /** Text formatting. */
  formatting?: unknown;
  /** Font family. */
  family?: unknown;
}

/** Marker shapes a label style draws instead of a bubble. */
const LABEL_SHAPES: Readonly<Record<string, string>> = {
  xcross: 'xcross',
  cross: 'cross',
  triangleup: 'triangle_up',
  triangledown: 'triangle_down',
  flag: 'flag',
  circle: 'circle',
  arrowup: 'arrow_up',
  arrowdown: 'arrow_down',
  square: 'square',
  diamond: 'diamond',
};

/**
 * Returns where a label style puts its bubble relative to the anchor; the
 * pointer is on the bubble's side facing the anchor.
 * @param style Label style.
 * @return Offsets of the bubble (-1 left/up, 0 centered, 1 right/down), or
 *     null for styles without a bubble.
 */
function bubblePlacement(style: string): {
  dx: -1 | 0 | 1;
  dy: -1 | 0 | 1;
} | null {
  switch (style) {
    case 'label_down':
      return {dx: 0, dy: -1};
    case 'label_up':
      return {dx: 0, dy: 1};
    case 'label_left':
      return {dx: 1, dy: 0};
    case 'label_right':
      return {dx: -1, dy: 0};
    case 'label_lower_left':
      return {dx: 1, dy: -1};
    case 'label_lower_right':
      return {dx: -1, dy: -1};
    case 'label_upper_left':
      return {dx: 1, dy: 1};
    case 'label_upper_right':
      return {dx: -1, dy: 1};
    case 'label_center':
      return {dx: 0, dy: 0};
    default:
      return null;
  }
}

/**
 * Paints a label: a bubble with a pointer touching its anchor, a marker
 * shape with its text beside it, or plain or outlined text.
 * @param ctx Canvas context.
 * @param label Label geometry, text and colors.
 * @return The painted rectangle (for tooltips).
 */
export function paintLabel(
  ctx: CanvasRenderingContext2D,
  label: LabelPaint
): PaintRect {
  const {at, lines, style} = label;
  const font = {
    size: label.size,
    formatting: label.formatting,
    family: label.family,
  };
  const shape = LABEL_SHAPES[style];
  if (shape) {
    const rect = label.color
      ? paintMarker(ctx, shape, at, label.shapeSize, label.color)
      : {
          x: at.x - label.shapeSize / 2,
          y: at.y - label.shapeSize / 2,
          width: label.shapeSize,
          height: label.shapeSize,
        };
    if (lines.length === 0) return rect;
    const below = style === 'triangleup' || style === 'arrowup';
    const text = paintTextBlock(
      ctx,
      lines,
      {
        x: at.x,
        y: below ? rect.y + rect.height + 2 : rect.y - 2,
      },
      {
        ...font,
        color: label.textColor,
        align: 'center',
        baseline: below ? 'top' : 'bottom',
      }
    );
    return union(rect, text);
  }
  const placement = bubblePlacement(style);
  if (!placement) {
    return paintTextBlock(ctx, lines, at, {
      ...font,
      color: label.textColor,
      align: 'center',
      baseline: 'middle',
      outline: style === 'text_outline' ? label.color : null,
    });
  }
  const measured = measureText(ctx, lines, font);
  const width = Math.max(measured.width + PADDING * 2, label.size);
  const height = Math.max(measured.height + PADDING, label.size + PADDING);
  const {dx, dy} = placement;
  const pointer = dx === 0 && dy === 0 ? 0 : POINTER;
  // The bubble sits beside the anchor on the side the style names; a
  // corner style moves it diagonally so the pointer is at that corner.
  const left =
    dx === 0
      ? at.x - width / 2
      : dx > 0
        ? at.x + (dy === 0 ? pointer : 0)
        : at.x - width - (dy === 0 ? pointer : 0);
  const top =
    dy === 0
      ? at.y - height / 2
      : dy > 0
        ? at.y + pointer
        : at.y - height - pointer;
  if (label.color) {
    ctx.fillStyle = label.color;
    ctx.setLineDash([]);
    ctx.beginPath();
    roundedRect(ctx, left, top, width, height, 3);
    ctx.fill();
    if (pointer > 0) {
      ctx.beginPath();
      ctx.moveTo(at.x, at.y);
      if (dy === 0) {
        const edge = dx > 0 ? left : left + width;
        ctx.lineTo(edge, at.y - pointer / 1.5);
        ctx.lineTo(edge, at.y + pointer / 1.5);
      } else {
        const edge = dy > 0 ? top : top + height;
        const base =
          dx === 0 ? at.x : dx > 0 ? left + pointer : left + width - pointer;
        ctx.lineTo(base - pointer / 1.5, edge);
        ctx.lineTo(base + pointer / 1.5, edge);
      }
      ctx.closePath();
      ctx.fill();
    }
  }
  const textX =
    label.textAlign === 'left'
      ? left + PADDING
      : label.textAlign === 'right'
        ? left + width - PADDING
        : left + width / 2;
  paintTextBlock(
    ctx,
    lines,
    {x: textX, y: top + height / 2},
    {
      ...font,
      color: label.textColor,
      align: label.textAlign,
      baseline: 'middle',
    }
  );
  return {
    x: Math.min(left, at.x),
    y: Math.min(top, at.y),
    width: Math.max(left + width, at.x) - Math.min(left, at.x),
    height: Math.max(top + height, at.y) - Math.min(top, at.y),
  };
}

/**
 * Returns the smallest rectangle holding two rectangles.
 * @param a First rectangle.
 * @param b Second rectangle.
 * @return Union.
 */
export function union(a: PaintRect, b: PaintRect): PaintRect {
  const x = Math.min(a.x, b.x);
  const y = Math.min(a.y, b.y);
  return {
    x,
    y,
    width: Math.max(a.x + a.width, b.x + b.width) - x,
    height: Math.max(a.y + a.height, b.y + b.height) - y,
  };
}

/**
 * Traces a rounded rectangle (without `roundRect`, which older canvases
 * lack).
 * @param ctx Canvas context.
 * @param x Left.
 * @param y Top.
 * @param width Width.
 * @param height Height.
 * @param radius Corner radius.
 */
function roundedRect(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  width: number,
  height: number,
  radius: number
): void {
  const r = Math.min(radius, width / 2, height / 2);
  ctx.moveTo(x + r, y);
  ctx.lineTo(x + width - r, y);
  ctx.quadraticCurveTo(x + width, y, x + width, y + r);
  ctx.lineTo(x + width, y + height - r);
  ctx.quadraticCurveTo(x + width, y + height, x + width - r, y + height);
  ctx.lineTo(x + r, y + height);
  ctx.quadraticCurveTo(x, y + height, x, y + height - r);
  ctx.lineTo(x, y + r);
  ctx.quadraticCurveTo(x, y, x + r, y);
  ctx.closePath();
}

/**
 * Extends a segment to the pane's edges.
 * @param a First point.
 * @param b Second point.
 * @param extend `none`, `left`, `right` or `both`.
 * @param width Pane width.
 * @return The extended end points (vertical segments are not extended).
 */
export function extendSegment(
  a: PaintPoint,
  b: PaintPoint,
  extend: unknown,
  width: number
): [PaintPoint, PaintPoint] {
  if (
    a.x === b.x ||
    (extend !== 'left' && extend !== 'right' && extend !== 'both')
  ) {
    return [a, b];
  }
  const [left, right] = a.x <= b.x ? [a, b] : [b, a];
  const slope = (right.y - left.y) / (right.x - left.x);
  // Far beyond the pane rather than at its edge, so a clipped context
  // shows the line all the way across.
  const reach = Math.max(width, 1) * 4;
  const start =
    extend === 'left' || extend === 'both'
      ? {x: -reach, y: left.y + (-reach - left.x) * slope}
      : left;
  const end =
    extend === 'right' || extend === 'both'
      ? {x: reach, y: right.y + (reach - right.x) * slope}
      : right;
  return [start, end];
}

/**
 * Paints an arrowhead at the end of a segment.
 * @param ctx Canvas context.
 * @param from Tail.
 * @param to Head.
 * @param width Line width.
 */
function arrowhead(
  ctx: CanvasRenderingContext2D,
  from: PaintPoint,
  to: PaintPoint,
  width: number
): void {
  const angle = Math.atan2(to.y - from.y, to.x - from.x);
  const size = 6 + width * 2;
  ctx.beginPath();
  ctx.moveTo(to.x, to.y);
  ctx.lineTo(
    to.x - size * Math.cos(angle - Math.PI / 7),
    to.y - size * Math.sin(angle - Math.PI / 7)
  );
  ctx.lineTo(
    to.x - size * Math.cos(angle + Math.PI / 7),
    to.y - size * Math.sin(angle + Math.PI / 7)
  );
  ctx.closePath();
  ctx.fill();
}

/** Stroke of a segment. */
export interface SegmentPaint {
  /** Color. */
  color: string;
  /** Width in pixels. */
  width: number;
  /** `solid`, `dashed`, `dotted`, `arrow_left`, `arrow_right`, `arrow_both`. */
  style: unknown;
  /** `none`, `left`, `right` or `both`. */
  extend: unknown;
}

/**
 * Paints a line segment with its extensions and arrowheads.
 * @param ctx Canvas context.
 * @param a First point.
 * @param b Second point.
 * @param stroke Color, width, style and extension.
 * @param paneWidth Pane width, for extensions.
 */
export function paintSegment(
  ctx: CanvasRenderingContext2D,
  a: PaintPoint,
  b: PaintPoint,
  stroke: SegmentPaint,
  paneWidth: number
): void {
  const [start, end] = extendSegment(a, b, stroke.extend, paneWidth);
  const width = Math.min(50, Math.max(1, stroke.width));
  ctx.strokeStyle = stroke.color;
  ctx.fillStyle = stroke.color;
  ctx.lineWidth = width;
  ctx.setLineDash(dashFor(stroke.style, width));
  ctx.beginPath();
  ctx.moveTo(start.x, start.y);
  ctx.lineTo(end.x, end.y);
  ctx.stroke();
  ctx.setLineDash([]);
  if (stroke.style === 'arrow_right' || stroke.style === 'arrow_both') {
    arrowhead(ctx, a, b, width);
  }
  if (stroke.style === 'arrow_left' || stroke.style === 'arrow_both') {
    arrowhead(ctx, b, a, width);
  }
}

/**
 * Traces a polyline, straight or as a Catmull-Rom curve through its points.
 * @param ctx Canvas context.
 * @param points Points.
 * @param curved Whether to draw a curve.
 * @param closed Whether the path closes.
 */
export function tracePolyline(
  ctx: CanvasRenderingContext2D,
  points: readonly PaintPoint[],
  curved: boolean,
  closed: boolean
): void {
  const first = points[0];
  if (!first) return;
  ctx.moveTo(first.x, first.y);
  if (!curved || points.length < 3) {
    for (const point of points.slice(1)) {
      ctx.lineTo(point.x, point.y);
    }
    if (closed) ctx.closePath();
    return;
  }
  const count = points.length;
  const at = (index: number): PaintPoint => {
    if (closed) return points[((index % count) + count) % count] ?? first;
    return points[Math.min(count - 1, Math.max(0, index))] ?? first;
  };
  const segments = closed ? count : count - 1;
  for (let i = 0; i < segments; i++) {
    const p0 = at(i - 1);
    const p1 = at(i);
    const p2 = at(i + 1);
    const p3 = at(i + 2);
    ctx.bezierCurveTo(
      p1.x + (p2.x - p0.x) / 6,
      p1.y + (p2.y - p0.y) / 6,
      p2.x - (p3.x - p1.x) / 6,
      p2.y - (p3.y - p1.y) / 6,
      p2.x,
      p2.y
    );
  }
  if (closed) ctx.closePath();
}

/** One cell of a table to paint. */
export interface TableCellPaint {
  /** Column, from zero. */
  column: number;
  /** Row, from zero. */
  row: number;
  /** Text lines. */
  lines: readonly string[];
  /** Text color. */
  textColor: string;
  /** Background, or null. */
  background: string | null;
  /** Text size in pixels. */
  size: number;
  /** Width in percent of the pane, 0 for automatic. */
  widthPct: number;
  /** Height in percent of the pane, 0 for automatic. */
  heightPct: number;
  /** Horizontal alignment. */
  halign: 'left' | 'center' | 'right';
  /** Vertical alignment. */
  valign: 'top' | 'middle' | 'bottom';
  /** Formatting. */
  formatting?: unknown;
  /** Font family. */
  family?: unknown;
  /** Hover text. */
  tooltip: string;
}

/** A table to paint. */
export interface TablePaint {
  /** `top_left`, `middle_center`, `bottom_right`, ... */
  position: string;
  /** Columns. */
  columns: number;
  /** Rows. */
  rows: number;
  /** Cells that have content or styling. */
  cells: readonly TableCellPaint[];
  /** Merged ranges `[start column, start row, end column, end row]`. */
  merges: ReadonlyArray<readonly [number, number, number, number]>;
  /** Table background, or null. */
  background: string | null;
  /** Frame color, or null. */
  frameColor: string | null;
  /** Frame width. */
  frameWidth: number;
  /** Cell border color, or null. */
  borderColor: string | null;
  /** Cell border width. */
  borderWidth: number;
}

/** A painted table cell's area and tooltip, for hover. */
export interface TableHit {
  /** Cell rectangle. */
  rect: PaintRect;
  /** Hover text (may be empty). */
  tooltip: string;
  /** Cell text. */
  text: string;
}

/** Gap between a table and the pane's edge, in pixels. */
const TABLE_MARGIN = 8;

/**
 * Lays out and paints a table anchored to the pane.
 * @param ctx Canvas context.
 * @param table Table.
 * @param pane Pane size.
 * @return Painted cells with their rectangles.
 */
export function paintTable(
  ctx: CanvasRenderingContext2D,
  table: TablePaint,
  pane: {width: number; height: number}
): TableHit[] {
  const columns = Math.max(0, Math.min(100, Math.floor(table.columns)));
  const rows = Math.max(0, Math.min(100, Math.floor(table.rows)));
  if (columns === 0 || rows === 0) return [];
  const widths = Array.from({length: columns}, () => 0);
  const heights = Array.from({length: rows}, () => 0);
  const covered = new Set<string>();
  const spans = new Map<string, readonly [number, number, number, number]>();
  for (const merge of table.merges) {
    const [c0, r0, c1, r1] = merge;
    if (c0 < 0 || r0 < 0 || c1 >= columns || r1 >= rows) continue;
    spans.set(`${c0}:${r0}`, merge);
    for (let r = r0; r <= r1; r++) {
      for (let c = c0; c <= c1; c++) {
        if (r !== r0 || c !== c0) covered.add(`${c}:${r}`);
      }
    }
  }
  const cells = table.cells.filter(
    cell =>
      cell.column >= 0 &&
      cell.column < columns &&
      cell.row >= 0 &&
      cell.row < rows &&
      !covered.has(`${cell.column}:${cell.row}`)
  );
  for (const cell of cells) {
    if (spans.has(`${cell.column}:${cell.row}`)) continue;
    const size = measureText(ctx, cell.lines, cell);
    const width =
      cell.widthPct > 0
        ? (cell.widthPct / 100) * pane.width
        : cell.lines.length > 0
          ? size.width + PADDING * 2
          : 0;
    const height =
      cell.heightPct > 0
        ? (cell.heightPct / 100) * pane.height
        : cell.lines.length > 0
          ? size.height + PADDING
          : 0;
    widths[cell.column] = Math.max(widths[cell.column] ?? 0, width);
    heights[cell.row] = Math.max(heights[cell.row] ?? 0, height);
  }
  // A merged cell widens the last column and row it spans when its text
  // does not fit the cells under it.
  for (const cell of cells) {
    const span = spans.get(`${cell.column}:${cell.row}`);
    if (!span) continue;
    const size = measureText(ctx, cell.lines, cell);
    const [c0, r0, c1, r1] = span;
    const across = widths.slice(c0, c1 + 1).reduce((a, b) => a + b, 0);
    const down = heights.slice(r0, r1 + 1).reduce((a, b) => a + b, 0);
    const needW = cell.lines.length ? size.width + PADDING * 2 : 0;
    const needH = cell.lines.length ? size.height + PADDING : 0;
    if (needW > across) widths[c1] = (widths[c1] ?? 0) + needW - across;
    if (needH > down) heights[r1] = (heights[r1] ?? 0) + needH - down;
  }
  const frame = table.frameColor ? Math.max(0, table.frameWidth) : 0;
  const border = table.borderColor ? Math.max(0, table.borderWidth) : 0;
  const total = (sizes: number[]) =>
    sizes.reduce((sum, size) => sum + size, 0) +
    border * Math.max(0, sizes.length - 1) +
    frame * 2;
  const tableWidth = total(widths);
  const tableHeight = total(heights);
  const [vertical = 'top', horizontal = 'right'] = table.position.split('_');
  const left =
    horizontal === 'left'
      ? TABLE_MARGIN
      : horizontal === 'center'
        ? (pane.width - tableWidth) / 2
        : pane.width - tableWidth - TABLE_MARGIN;
  const top =
    vertical === 'top'
      ? TABLE_MARGIN
      : vertical === 'middle'
        ? (pane.height - tableHeight) / 2
        : pane.height - tableHeight - TABLE_MARGIN;
  const xs: number[] = [];
  let cursor = left + frame;
  for (const width of widths) {
    xs.push(cursor);
    cursor += width + border;
  }
  const ys: number[] = [];
  cursor = top + frame;
  for (const height of heights) {
    ys.push(cursor);
    cursor += height + border;
  }
  ctx.setLineDash([]);
  if (table.background) {
    ctx.fillStyle = table.background;
    ctx.fillRect(left, top, tableWidth, tableHeight);
  }
  if (border > 0 && table.borderColor) {
    ctx.strokeStyle = table.borderColor;
    ctx.lineWidth = border;
    ctx.beginPath();
    for (const x of xs.slice(1)) {
      ctx.moveTo(x - border / 2, top + frame);
      ctx.lineTo(x - border / 2, top + tableHeight - frame);
    }
    for (const y of ys.slice(1)) {
      ctx.moveTo(left + frame, y - border / 2);
      ctx.lineTo(left + tableWidth - frame, y - border / 2);
    }
    ctx.stroke();
  }
  if (frame > 0 && table.frameColor) {
    ctx.strokeStyle = table.frameColor;
    ctx.lineWidth = frame;
    ctx.strokeRect(
      left + frame / 2,
      top + frame / 2,
      tableWidth - frame,
      tableHeight - frame
    );
  }
  const hits: TableHit[] = [];
  for (const cell of cells) {
    const [c0, r0, c1, r1] = spans.get(`${cell.column}:${cell.row}`) ?? [
      cell.column,
      cell.row,
      cell.column,
      cell.row,
    ];
    const x = xs[c0] ?? left;
    const y = ys[r0] ?? top;
    const width = (xs[c1] ?? x) + (widths[c1] ?? 0) - x;
    const height = (ys[r1] ?? y) + (heights[r1] ?? 0) - y;
    if (width <= 0 || height <= 0) continue;
    if (cell.background) {
      ctx.fillStyle = cell.background;
      ctx.fillRect(x, y, width, height);
    }
    if (cell.lines.length > 0) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(x, y, width, height);
      ctx.clip();
      paintTextBlock(
        ctx,
        cell.lines,
        {
          x:
            cell.halign === 'left'
              ? x + PADDING
              : cell.halign === 'right'
                ? x + width - PADDING
                : x + width / 2,
          y:
            cell.valign === 'top'
              ? y + PADDING / 2
              : cell.valign === 'bottom'
                ? y + height - PADDING / 2
                : y + height / 2,
        },
        {
          size: cell.size,
          color: cell.textColor,
          align: cell.halign,
          baseline: cell.valign,
          formatting: cell.formatting,
          family: cell.family,
        }
      );
      ctx.restore();
    }
    hits.push({
      rect: {x, y, width, height},
      tooltip: cell.tooltip,
      text: cell.lines.join('\n'),
    });
  }
  return hits;
}

/**
 * Wraps text into lines that fit a width, breaking at spaces.
 * @param ctx Canvas context whose font is set.
 * @param lines Lines to wrap.
 * @param width Width in pixels.
 * @return Wrapped lines.
 */
export function wrapLines(
  ctx: CanvasRenderingContext2D,
  lines: readonly string[],
  width: number
): string[] {
  const wrapped: string[] = [];
  for (const line of lines) {
    let current = '';
    for (const word of line.split(' ')) {
      const next = current ? `${current} ${word}` : word;
      if (current && ctx.measureText(next).width > width) {
        wrapped.push(current);
        current = word;
      } else {
        current = next;
      }
    }
    wrapped.push(current);
    if (wrapped.length >= MAX_LINES) break;
  }
  return wrapped.slice(0, MAX_LINES);
}
