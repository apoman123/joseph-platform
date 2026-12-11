/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Paints the visuals of a script result: `bgcolor` bands,
 * `barcolor` recoloring, `plotcandle`/`plotbar` bars, `plotshape`,
 * `plotchar` and `plotarrow` markers, `hline` levels, `fill` between plots
 * or levels (per-bar colors, gradients, gaps), and the drawing objects
 * `line`, `label`, `box`, `table`, `polyline` and `linefill` with every
 * Pine property the result carries. Python visuals use the same kinds with
 * fewer keys and keep their defaults (translucent boxes and fills, plain
 * labels).
 *
 * Every field is untrusted: numbers must be finite, colors literal hex and
 * text is painted as plain text.
 */

import {
  dashFor,
  extendSegment,
  paintLabel,
  paintMarker,
  paintSegment,
  paintTable,
  paintTextBlock,
  scriptColor,
  scriptFont,
  textLines,
  textSizePx,
  tracePolyline,
  wrapLines,
  SCRIPT_SHAPE_SIZES,
  type CoordinateTransform,
  type PaintPoint,
  type PaintRect,
  type TableCellPaint,
} from '@joseph/chart-core';
import type {
  PlotSeries,
  ScriptResult,
  ScriptVisual,
  VisualData,
} from '@joseph/contracts';
import type {BarGrid} from './script-bars';

/** A hover area with its text (label and table cell tooltips). */
export interface ScriptHit {
  /** Area in pane pixels. */
  rect: PaintRect;
  /** Tooltip text. */
  text: string;
}

/** What visuals paint into. */
export interface VisualFrame {
  /** Canvas context clipped to the pane. */
  ctx: CanvasRenderingContext2D;
  /** Frame transforms. */
  transform: CoordinateTransform;
  /** Bar grid of the result. */
  grid: BarGrid;
  /** The result (fills read its series). */
  result: ScriptResult;
  /** Collected hover areas. */
  hits: ScriptHit[];
  /**
   * Whether the frame is a study's own pane, whose scale is not the
   * chart's prices: shapes above or below the bar go to its top or bottom.
   */
  ownPane?: boolean;
}

/** Most table rows painted (the engine's `joseph_script.TABLE_MAX_ROWS`). */
export const TABLE_MAX_ROWS = 20;

/** Most cells per table row (`joseph_script.TABLE_MAX_COLUMNS`). */
export const TABLE_MAX_COLUMNS = 16;

/** Most points of one polyline (Pine's limit is 10,000). */
const MAX_POLYLINE_POINTS = 10_000;

/** Gap between a bar and a shape above or below it, in pixels. */
const SHAPE_GAP = 4;

/**
 * Reads a finite numeric coordinate from untrusted output.
 * @param value Value.
 * @return Finite bounded number or null.
 */
export function numeric(value: unknown): number | null {
  return typeof value === 'number' &&
    Number.isFinite(value) &&
    Math.abs(value) < 1e16
    ? value
    : null;
}

/**
 * Converts a bounded plain text without interpreting markup.
 * @param value Text or scalar.
 * @param limit Most characters.
 * @return Text.
 */
export function plainText(value: unknown, limit = 300): string {
  return typeof value === 'string' || typeof value === 'number'
    ? String(value).slice(0, limit)
    : '';
}

/**
 * Reads the bounded cells of an untrusted Python table.
 * @param rows Declared `rows`.
 * @return At most `TABLE_MAX_ROWS` rows of `TABLE_MAX_COLUMNS` cells, as
 *     plain text; non-array rows are skipped.
 */
export function tableCells(rows: unknown): string[][] {
  if (!Array.isArray(rows)) return [];
  return rows
    .slice(0, TABLE_MAX_ROWS)
    .filter((row): row is unknown[] => Array.isArray(row))
    .map(row => row.slice(0, TABLE_MAX_COLUMNS).map(cell => plainText(cell)));
}

/**
 * Returns a visual's opacity (Pine colors carry their own alpha and say 1).
 * @param data Visual data.
 * @param fallback Python default.
 * @return Opacity from 0 to 1.
 */
function opacityOf(data: VisualData, fallback = 0.15): number {
  return Math.min(1, Math.max(0, numeric(data.opacity) ?? fallback));
}

/**
 * Returns the x of a visual's bar time with its offset in bars.
 * @param frame Frame.
 * @param timeMs Time.
 * @param offset Offset in bars.
 * @return X, or null.
 */
function barX(
  frame: VisualFrame,
  timeMs: unknown,
  offset: unknown
): number | null {
  const time = numeric(timeMs);
  if (time === null) return null;
  const shift = Math.round(numeric(offset) ?? 0);
  const index = frame.grid.indexOf(time);
  if (index >= 0) return frame.grid.xAt(index + shift);
  const x = frame.grid.xOfTime(time);
  return x === null ? null : x + shift * frame.grid.spacing;
}

/**
 * Returns the y of a price.
 * @param frame Frame.
 * @param price Price.
 * @return Y, or null.
 */
function priceY(frame: VisualFrame, price: unknown): number | null {
  const value = numeric(price);
  return value === null ? null : frame.transform.priceToY(value);
}

/**
 * Paints a `bgcolor` band across the pane's height on one bar.
 * @param frame Frame.
 * @param data Visual data.
 */
function paintBackground(frame: VisualFrame, data: VisualData): void {
  const x = barX(frame, data.time_ms, data.offset);
  const color = scriptColor(data.color);
  if (x === null || color === null) return;
  const {ctx, grid, transform} = frame;
  ctx.globalAlpha = opacityOf(data);
  ctx.fillStyle = color;
  // Neighboring bands touch, so a run of bars reads as one band.
  ctx.fillRect(x - grid.spacing / 2, 0, grid.spacing + 0.5, transform.height);
  ctx.globalAlpha = 1;
}

/**
 * Paints a candle, a bar or a recolored chart bar.
 * @param frame Frame.
 * @param visual Visual of kind `candle`, `bar` or `barcolor`.
 */
function paintOhlc(frame: VisualFrame, visual: ScriptVisual): void {
  const data = visual.data;
  const x = barX(frame, data.time_ms, data.offset);
  const color = scriptColor(data.color);
  if (x === null || color === null) return;
  const o = priceY(frame, data.open);
  const h = priceY(frame, data.high);
  const l = priceY(frame, data.low);
  const c = priceY(frame, data.close);
  if (o === null || h === null || l === null || c === null) return;
  const {ctx, grid} = frame;
  const half = Math.max(1, Math.min(12, grid.spacing * 0.35));
  ctx.setLineDash([]);
  ctx.lineWidth = 1;
  ctx.strokeStyle = scriptColor(data.wickcolor) ?? color;
  ctx.beginPath();
  ctx.moveTo(x, h);
  ctx.lineTo(x, l);
  if (visual.kind === 'bar') {
    ctx.moveTo(x - half, o);
    ctx.lineTo(x, o);
    ctx.moveTo(x, c);
    ctx.lineTo(x + half, c);
    ctx.strokeStyle = color;
    ctx.lineWidth = Math.max(1, Math.min(3, grid.spacing / 6));
    ctx.stroke();
    return;
  }
  ctx.stroke();
  ctx.fillStyle = color;
  const top = Math.min(o, c);
  const height = Math.max(1, Math.abs(c - o));
  ctx.fillRect(x - half, top, half * 2, height);
  const border = scriptColor(data.bordercolor);
  if (border && border !== color) {
    ctx.strokeStyle = border;
    ctx.strokeRect(x - half + 0.5, top + 0.5, half * 2 - 1, height - 1);
  }
}

/**
 * Returns the largest absolute value of a `plotarrow` series' arrows.
 * @param frame Frame.
 * @param plot Series name.
 * @return Largest magnitude (1 when unknown).
 */
function arrowScale(frame: VisualFrame, plot: unknown): number {
  let largest = 0;
  for (const visual of frame.result.bar_visuals ?? []) {
    if (visual.kind !== 'shape' || visual.data.plot !== plot) continue;
    largest = Math.max(largest, Math.abs(numeric(visual.data.value) ?? 0));
  }
  return largest || 1;
}

/**
 * Paints a `plotshape`, `plotchar` or `plotarrow` marker with its text.
 * @param frame Frame.
 * @param data Visual data.
 */
function paintShape(frame: VisualFrame, data: VisualData): void {
  const x = barX(frame, data.time_ms, data.offset);
  const color = scriptColor(data.color);
  if (x === null || color === null) return;
  const {ctx, transform} = frame;
  if (x < -40 || x > transform.width + 40) return;
  const size = textSizePx(data.size, SCRIPT_SHAPE_SIZES);
  const placement =
    typeof data.location === 'string'
      ? data.location
      : data.position === 'above'
        ? 'abovebar'
        : data.position === 'below'
          ? 'belowbar'
          : data.position === 'top' || data.position === 'bottom'
            ? data.position
            : 'absolute';
  const location =
    frame.ownPane && placement === 'abovebar'
      ? 'top'
      : frame.ownPane && placement === 'belowbar'
        ? 'bottom'
        : placement;
  const textColor = scriptColor(data.textcolor) ?? color;
  const lines = textLines(plainText(data.text, 500));
  const minHeight = numeric(data.arrow_min_height);
  const maxHeight = numeric(data.arrow_max_height);
  if (minHeight !== null && maxHeight !== null) {
    // plotarrow: up arrows under the bar for positive values, down arrows
    // over it for negative ones, longer for larger magnitudes.
    const value = numeric(data.value) ?? 0;
    if (value === 0) return;
    const up = value > 0;
    const anchor = priceY(frame, up ? data.low : data.high);
    if (anchor === null) return;
    const length =
      minHeight +
      ((maxHeight - minHeight) * Math.abs(value)) /
        arrowScale(frame, data.plot);
    const tip = anchor + (up ? SHAPE_GAP : -SHAPE_GAP);
    const tail = tip + (up ? length : -length);
    ctx.strokeStyle = color;
    ctx.fillStyle = color;
    ctx.lineWidth = 2;
    ctx.setLineDash([]);
    ctx.beginPath();
    ctx.moveTo(x, tail);
    ctx.lineTo(x, tip);
    ctx.stroke();
    paintMarker(
      ctx,
      up ? 'triangle_up' : 'triangle_down',
      {x, y: tip + (up ? 4 : -4)},
      8,
      color
    );
    if (lines.length) {
      paintTextBlock(
        ctx,
        lines,
        {x, y: tail + (up ? 2 : -2)},
        {
          size: 11,
          color: textColor,
          align: 'center',
          baseline: up ? 'top' : 'bottom',
        }
      );
    }
    return;
  }
  const half = size / 2;
  let y: number | null;
  switch (location) {
    case 'abovebar': {
      const high = priceY(frame, data.high ?? data.price);
      y = high === null ? null : high - SHAPE_GAP - half;
      break;
    }
    case 'belowbar': {
      const low = priceY(frame, data.low ?? data.price);
      y = low === null ? null : low + SHAPE_GAP + half;
      break;
    }
    case 'top':
      y = SHAPE_GAP + half;
      break;
    case 'bottom':
      y = transform.height - SHAPE_GAP - half;
      break;
    default:
      y = priceY(frame, data.price ?? data.value);
      break;
  }
  if (y === null) return;
  const char = plainText(data.char, 4);
  const shape = plainText(data.shape) || plainText(data.pine_shape);
  if (shape === 'character' || char) {
    if (char) {
      paintTextBlock(
        ctx,
        [char],
        {x, y},
        {
          size: Math.round(size * 1.4),
          color,
          align: 'center',
          baseline: 'middle',
        }
      );
    }
  } else {
    paintMarker(ctx, shape || 'circle', {x, y}, size, color);
  }
  if (!lines.length) return;
  const below = location === 'belowbar' || location === 'bottom';
  paintTextBlock(
    ctx,
    lines,
    {x, y: below ? y + half + 2 : y - half - 2},
    {
      size: 11,
      color: textColor,
      align: 'center',
      baseline: below ? 'top' : 'bottom',
    }
  );
}

/**
 * Paints an `hline` across the pane.
 * @param frame Frame.
 * @param data Visual data.
 */
function paintLevel(frame: VisualFrame, data: VisualData): void {
  // A level hidden in the study's style still bounds its fills.
  if (data.hidden === true) return;
  const y = priceY(frame, data.price);
  const color = scriptColor(data.color) ?? '#8fa5b3';
  if (y === null) return;
  const {ctx, transform} = frame;
  const width = Math.min(10, Math.max(1, numeric(data.width) ?? 1));
  ctx.strokeStyle = color;
  ctx.fillStyle = color;
  ctx.lineWidth = width;
  ctx.setLineDash(dashFor(data.style, width));
  ctx.beginPath();
  ctx.moveTo(0, y);
  ctx.lineTo(transform.width, y);
  ctx.stroke();
  ctx.setLineDash([]);
  const text = plainText(data.text);
  if (text) {
    ctx.font = scriptFont(11);
    ctx.fillText(text, 5, y - 4);
  }
}

/** Values of one fill edge by bar time. */
type Edge = Map<number, {value: number | null; color: string | null}>;

/**
 * Reads one edge of a fill: a plot series, or a level's constant price.
 * @param frame Frame.
 * @param name Plot name or hline id.
 * @return Values by bar time, or null when the edge does not exist.
 */
function fillEdge(frame: VisualFrame, name: unknown): Edge | null {
  const {result, grid} = frame;
  const plot: PlotSeries | undefined = result.plots.find(p => p.name === name);
  if (plot) {
    const style = result.plot_styles?.[plot.name] ?? {};
    const main = scriptColor(style.color);
    return new Map(
      plot.points.map(point => [
        point.time_ms,
        {
          value: numeric(point.value),
          color:
            point.hidden === true ? null : (scriptColor(point.color) ?? main),
        },
      ])
    );
  }
  const level = result.visuals?.find(
    row => row.kind === 'hline' && row.id === name
  );
  if (!level) return null;
  const price = numeric(level.data.price);
  return new Map(
    grid.times.map(time => [
      time,
      {value: price, color: scriptColor(level.data.color)},
    ])
  );
}

/**
 * Paints a `fill` between two plots or two levels: one band per run of
 * bars in one color, per-bar quads when the color changes, and a vertical
 * gradient per bar for gradient fills.
 * @param frame Frame.
 * @param data Visual data.
 */
function paintFill(frame: VisualFrame, data: VisualData): void {
  if (data.hidden === true) return;
  const {ctx, transform, grid, result} = frame;
  const levels =
    typeof data.first === 'string' &&
    typeof data.second === 'string' &&
    data.first.startsWith('hline:') &&
    data.second.startsWith('hline:') &&
    !result.plots.some(p => p.name === data.first || p.name === data.second);
  const main = scriptColor(data.color);
  ctx.globalAlpha = opacityOf(data);
  if (levels && !Array.isArray(data.colors)) {
    // Between two levels the band spans the whole pane, as in TradingView.
    const first = result.visuals?.find(row => row.id === data.first);
    const second = result.visuals?.find(row => row.id === data.second);
    const a = priceY(frame, first?.data.price);
    const b = priceY(frame, second?.data.price);
    if (a === null || b === null || main === null) return;
    ctx.fillStyle = main;
    ctx.fillRect(0, Math.min(a, b), transform.width, Math.abs(a - b));
    ctx.globalAlpha = 1;
    return;
  }
  const top = fillEdge(frame, data.first);
  const bottom = fillEdge(frame, data.second);
  if (!top || !bottom) return;
  const perBar = new Map<number, string | null>();
  if (Array.isArray(data.colors)) {
    for (const entry of data.colors as unknown[]) {
      if (!entry || typeof entry !== 'object') continue;
      const row = entry as {time_ms?: unknown; color?: unknown};
      const time = numeric(row.time_ms);
      if (time !== null) perBar.set(time, scriptColor(row.color));
    }
  }
  const gradient =
    data.gradient && typeof data.gradient === 'object'
      ? {
          top: fillEdge(frame, (data.gradient as {top?: unknown}).top),
          bottom: fillEdge(frame, (data.gradient as {bottom?: unknown}).bottom),
        }
      : null;
  const showLast = numeric(data.show_last);
  const firstIndex =
    showLast !== null && showLast > 0
      ? Math.max(0, grid.times.length - showLast)
      : 0;
  const gaps = data.fill_gaps === true;
  let previous: {x: number; a: number; b: number} | null = null;
  // Runs of one plain color are filled as one polygon.
  let run: Array<{x: number; a: number; b: number}> = [];
  let runColor: string | null = null;
  const flush = () => {
    if (run.length >= 2 && runColor) {
      ctx.fillStyle = runColor;
      ctx.beginPath();
      run.forEach((p, i) => {
        if (i) ctx.lineTo(p.x, p.a);
        else ctx.moveTo(p.x, p.a);
      });
      for (const p of [...run].reverse()) {
        ctx.lineTo(p.x, p.b);
      }
      ctx.closePath();
      ctx.fill();
    }
    run = [];
  };
  grid.times.forEach((time, index) => {
    if (index < firstIndex) return;
    const x = grid.xAt(index);
    const a = priceY(frame, top.get(time)?.value);
    const b = priceY(frame, bottom.get(time)?.value);
    if (x === null || a === null || b === null) {
      if (!gaps) {
        flush();
        previous = null;
      }
      return;
    }
    const point = {x, a, b};
    if (gradient?.top && gradient.bottom) {
      const hi = gradient.top.get(time);
      const lo = gradient.bottom.get(time);
      const yHi = priceY(frame, hi?.value);
      const yLo = priceY(frame, lo?.value);
      if (
        previous &&
        yHi !== null &&
        yLo !== null &&
        hi?.color &&
        lo?.color &&
        yHi !== yLo
      ) {
        const shade = ctx.createLinearGradient(0, yHi, 0, yLo);
        shade.addColorStop(0, hi.color);
        shade.addColorStop(1, lo.color);
        quad(ctx, previous, point, shade);
      }
      previous = point;
      return;
    }
    const color = perBar.has(time) ? (perBar.get(time) ?? null) : main;
    if (color !== runColor) {
      // The bar's segment starts at the previous bar, in the new color.
      flush();
      runColor = color;
      if (previous) run.push(previous);
    }
    run.push(point);
    previous = point;
  });
  flush();
  ctx.globalAlpha = 1;
}

/**
 * Fills the quad between two bars of a fill.
 * @param ctx Canvas context.
 * @param from Earlier bar.
 * @param to Later bar.
 * @param style Fill style.
 */
function quad(
  ctx: CanvasRenderingContext2D,
  from: {x: number; a: number; b: number},
  to: {x: number; a: number; b: number},
  style: string | CanvasGradient
): void {
  ctx.fillStyle = style;
  ctx.beginPath();
  ctx.moveTo(from.x, from.a);
  ctx.lineTo(to.x, to.a);
  ctx.lineTo(to.x, to.b);
  ctx.lineTo(from.x, from.b);
  ctx.closePath();
  ctx.fill();
}

/**
 * Returns the end points of line data in pixels.
 * @param frame Frame.
 * @param data Line data.
 * @return Points, or null when a coordinate is missing.
 */
function linePoints(
  frame: VisualFrame,
  data: Readonly<Record<string, unknown>>
): [PaintPoint, PaintPoint] | null {
  const x1 = barX(frame, data.from_ms, 0);
  const x2 = barX(frame, data.to_ms, 0);
  const y1 = priceY(frame, data.from_price);
  const y2 = priceY(frame, data.to_price);
  if (x1 === null || x2 === null || y1 === null || y2 === null) return null;
  return [
    {x: x1, y: y1},
    {x: x2, y: y2},
  ];
}

/**
 * Paints a `line` drawing.
 * @param frame Frame.
 * @param data Visual data.
 */
function paintLine(frame: VisualFrame, data: VisualData): void {
  const points = linePoints(frame, data);
  const color = scriptColor(data.color) ?? '#5cb8e6';
  if (!points) return;
  paintSegment(
    frame.ctx,
    points[0],
    points[1],
    {
      color,
      width: numeric(data.width) ?? 1,
      style: data.style,
      extend: data.extend,
    },
    frame.transform.width
  );
}

/**
 * Paints a `linefill`: the area between two lines, their extensions
 * included.
 * @param frame Frame.
 * @param visual Linefill visual.
 */
function paintLinefill(frame: VisualFrame, visual: ScriptVisual): void {
  const data = visual.data;
  const lineData = (embedded: unknown, id: unknown) => {
    if (embedded && typeof embedded === 'object') {
      return embedded as Readonly<Record<string, unknown>>;
    }
    return frame.result.visuals?.find(
      row => row.id === id && row.kind === 'line'
    )?.data;
  };
  const first = lineData(data.first_line, data.first);
  const second = lineData(data.second_line, data.second);
  const color = scriptColor(data.color);
  if (!first || !second || !color) return;
  const a = linePoints(frame, first);
  const b = linePoints(frame, second);
  if (!a || !b) return;
  const width = frame.transform.width;
  const [a1, a2] = extendSegment(a[0], a[1], first.extend, width);
  const [b1, b2] = extendSegment(b[0], b[1], second.extend, width);
  const {ctx} = frame;
  ctx.globalAlpha = opacityOf(data);
  ctx.fillStyle = color;
  ctx.beginPath();
  tracePolyline(ctx, [a1, a2, b2, b1], false, true);
  ctx.fill();
  ctx.globalAlpha = 1;
}

/**
 * Paints a `box` drawing with its border, extension and text.
 * @param frame Frame.
 * @param data Visual data.
 */
function paintBox(frame: VisualFrame, data: VisualData): void {
  let x1 = barX(frame, data.from_ms, 0);
  let x2 = barX(frame, data.to_ms, 0);
  const y1 = priceY(frame, data.upper);
  const y2 = priceY(frame, data.lower);
  if (x1 === null || x2 === null || y1 === null || y2 === null) return;
  const {ctx, transform} = frame;
  const pine = 'border_color' in data || 'text_halign' in data;
  if (x1 > x2) [x1, x2] = [x2, x1];
  if (data.extend === 'left' || data.extend === 'both') x1 = -1;
  if (data.extend === 'right' || data.extend === 'both') {
    x2 = transform.width + 1;
  }
  const left = x1;
  const top = Math.min(y1, y2);
  const width = x2 - x1;
  const height = Math.abs(y2 - y1);
  const background = scriptColor(data.color);
  if (background) {
    ctx.globalAlpha = opacityOf(data);
    ctx.fillStyle = background;
    ctx.fillRect(left, top, width, height);
    ctx.globalAlpha = 1;
  }
  const border = pine ? scriptColor(data.border_color) : background;
  const borderWidth = pine ? (numeric(data.border_width) ?? 1) : 1;
  if (border && borderWidth > 0) {
    ctx.strokeStyle = border;
    ctx.lineWidth = Math.min(20, borderWidth);
    ctx.setLineDash(dashFor(data.border_style, borderWidth));
    ctx.strokeRect(left, top, width, height);
    ctx.setLineDash([]);
  }
  let lines = textLines(plainText(data.text, 4000));
  if (!lines.length) return;
  if (!pine) {
    ctx.fillStyle = background ?? '#e4edf1';
    ctx.font = scriptFont(11, 'none', 'monospace');
    ctx.fillText(lines.join(' '), left + 4, top + 14);
    return;
  }
  const halign = alignOf(data.text_halign);
  const valign = valignOf(data.text_valign);
  let size =
    data.text_size === 'auto' || data.text_size === undefined
      ? Math.max(6, Math.min(24, height / Math.max(1, lines.length) / 1.6))
      : textSizePx(data.text_size);
  ctx.font = scriptFont(size, data.text_formatting, data.text_font_family);
  if (data.text_wrap === 'auto') {
    lines = wrapLines(ctx, lines, Math.max(10, width - 8));
  }
  if (data.text_size === 'auto' || data.text_size === undefined) {
    const widest = Math.max(
      ...lines.map(line => ctx.measureText(line).width),
      1
    );
    size = Math.max(6, Math.min(size, (size * (width - 8)) / widest));
  }
  ctx.save();
  ctx.beginPath();
  ctx.rect(left, top, width, height);
  ctx.clip();
  paintTextBlock(
    ctx,
    lines,
    {
      x:
        halign === 'left'
          ? left + 4
          : halign === 'right'
            ? left + width - 4
            : left + width / 2,
      y:
        valign === 'top'
          ? top + 2
          : valign === 'bottom'
            ? top + height - 2
            : top + height / 2,
    },
    {
      size,
      color: scriptColor(data.text_color) ?? '#000000',
      align: halign,
      baseline: valign,
      formatting: data.text_formatting,
      family: data.text_font_family,
    }
  );
  ctx.restore();
}

/**
 * Reads a horizontal alignment.
 * @param value `left`, `center` or `right`.
 * @return Alignment (center by default).
 */
function alignOf(value: unknown): 'left' | 'center' | 'right' {
  return value === 'left' || value === 'right' ? value : 'center';
}

/**
 * Reads a vertical alignment.
 * @param value `top`, `center` or `bottom`.
 * @return Canvas baseline.
 */
function valignOf(value: unknown): 'top' | 'middle' | 'bottom' {
  return value === 'top' || value === 'bottom' ? value : 'middle';
}

/**
 * Paints a `label` drawing.
 * @param frame Frame.
 * @param data Visual data.
 */
function paintLabelVisual(frame: VisualFrame, data: VisualData): void {
  const x = barX(frame, data.time_ms, 0);
  if (x === null) return;
  const {ctx, transform} = frame;
  const text = plainText(data.text, 4000);
  if (typeof data.style !== 'string') {
    // A Python label: plain text beside its anchor.
    const anchor =
      data.position === 'above'
        ? (data.high ?? data.price)
        : data.position === 'below'
          ? (data.low ?? data.price)
          : data.price;
    const y = priceY(frame, anchor);
    if (y === null) return;
    ctx.fillStyle = scriptColor(data.color) ?? '#5cb8e6';
    ctx.font = scriptFont(11, 'none', 'monospace');
    ctx.fillText(
      text,
      x + 4,
      y + (data.position === 'above' ? -15 : data.position === 'below' ? 15 : 0)
    );
    return;
  }
  const y = priceY(frame, data.price);
  if (y === null) return;
  if (x < -400 || x > transform.width + 400) return;
  const style = data.style.replace(/^label\.style_/, '');
  const rect = paintLabel(ctx, {
    at: {x, y},
    lines: textLines(text),
    style,
    color: scriptColor(data.color),
    textColor: scriptColor(data.textcolor) ?? '#ffffff',
    size: textSizePx(data.size),
    shapeSize: textSizePx(data.size, SCRIPT_SHAPE_SIZES),
    textAlign: alignOf(data.textalign),
    formatting: data.text_formatting,
    family: data.text_font_family,
  });
  const tooltip = plainText(data.tooltip, 2000);
  if (tooltip) frame.hits.push({rect, text: tooltip});
}

/**
 * Paints a `polyline` drawing (Python polylines and Pine ones).
 * @param frame Frame.
 * @param data Visual data.
 */
function paintPolyline(frame: VisualFrame, data: VisualData): void {
  if (!Array.isArray(data.points)) return;
  const pine = 'line_color' in data || 'curved' in data;
  const points = (data.points as unknown[])
    .slice(0, pine ? MAX_POLYLINE_POINTS : 64)
    .flatMap(point => {
      if (!Array.isArray(point)) return [];
      const x = barX(frame, point[0], 0);
      const y = priceY(frame, point[1]);
      return x === null || y === null ? [] : [{x, y}];
    });
  if (points.length < 2) return;
  const {ctx} = frame;
  const stroke = scriptColor(data.color);
  const fill = scriptColor(data.fill);
  const width = numeric(pine ? data.line_width : data.width) ?? 1;
  ctx.beginPath();
  tracePolyline(ctx, points, data.curved === true, data.closed === true);
  if (fill) {
    ctx.fillStyle = fill;
    ctx.globalAlpha = pine ? 1 : opacityOf(data);
    ctx.fill();
    ctx.globalAlpha = 1;
  }
  if (stroke) {
    ctx.strokeStyle = stroke;
    ctx.lineWidth = Math.min(20, Math.max(1, width));
    ctx.setLineDash(dashFor(pine ? data.line_style : data.style, width));
    ctx.stroke();
    ctx.setLineDash([]);
  }
}

/**
 * Builds the table to paint from Pine cells or Python rows.
 * @param data Table data.
 * @return Columns, rows and cells.
 */
function tableOf(data: VisualData): {
  columns: number;
  rows: number;
  cells: TableCellPaint[];
} {
  const text = scriptColor(data.color) ?? '#e4edf1';
  const base = (
    column: number,
    row: number,
    value: string
  ): TableCellPaint => ({
    column,
    row,
    lines: textLines(value),
    textColor: text,
    background: null,
    size: 11,
    widthPct: 0,
    heightPct: 0,
    halign: 'center',
    valign: 'middle',
    family: 'monospace',
    tooltip: '',
  });
  const columnsPine = numeric(data.columns);
  if (columnsPine === null || !Array.isArray(data.cells)) {
    const rows = tableCells(data.rows);
    return {
      columns: Math.max(0, ...rows.map(row => row.length)),
      rows: rows.length,
      cells: rows.flatMap((row, r) => row.map((cell, c) => base(c, r, cell))),
    };
  }
  const cells = (data.cells as unknown[]).flatMap(entry => {
    if (!entry || typeof entry !== 'object') return [];
    const cell = entry as Record<string, unknown>;
    const column = numeric(cell.column);
    const row = numeric(cell.row);
    if (column === null || row === null) return [];
    return [
      {
        ...base(column, row, plainText(cell.text, 4000)),
        textColor: scriptColor(cell.text_color) ?? '#000000',
        background: scriptColor(cell.bgcolor),
        size: textSizePx(cell.text_size),
        widthPct: Math.min(100, Math.max(0, numeric(cell.width) ?? 0)),
        heightPct: Math.min(100, Math.max(0, numeric(cell.height) ?? 0)),
        halign: alignOf(cell.text_halign),
        valign: valignOf(cell.text_valign),
        formatting: cell.text_formatting,
        family: cell.text_font_family,
        tooltip: plainText(cell.tooltip, 2000),
      },
    ];
  });
  return {
    columns: columnsPine,
    rows: numeric(data.row_count) ?? 0,
    cells,
  };
}

/**
 * Paints a `table` anchored to the pane.
 * @param frame Frame.
 * @param data Visual data.
 */
function paintTableVisual(frame: VisualFrame, data: VisualData): void {
  const {columns, rows, cells} = tableOf(data);
  const pine = numeric(data.columns) !== null;
  const merges = Array.isArray(data.merges)
    ? (data.merges as unknown[]).flatMap(merge => {
        if (!Array.isArray(merge) || merge.length !== 4) return [];
        const span = merge.map(numeric);
        return span.every(value => value !== null)
          ? [span as unknown as readonly [number, number, number, number]]
          : [];
      })
    : [];
  const hits = paintTable(
    frame.ctx,
    {
      position: plainText(data.position) || 'top_right',
      columns,
      rows,
      cells,
      merges,
      background: scriptColor(data.background) ?? (pine ? null : '#122431'),
      frameColor: scriptColor(data.frame_color),
      frameWidth: numeric(data.frame_width) ?? 0,
      borderColor: scriptColor(data.border_color),
      borderWidth: numeric(data.border_width) ?? 0,
    },
    {width: frame.transform.width, height: frame.transform.height}
  );
  for (const hit of hits) {
    if (hit.tooltip) frame.hits.push({rect: hit.rect, text: hit.tooltip});
  }
}

/**
 * Paints one visual.
 * @param frame Frame.
 * @param visual Visual.
 */
export function paintVisual(frame: VisualFrame, visual: ScriptVisual): void {
  const data = visual.data;
  frame.ctx.save();
  try {
    switch (visual.kind) {
      case 'bgcolor':
        paintBackground(frame, data);
        break;
      case 'barcolor':
      case 'candle':
      case 'bar':
        paintOhlc(frame, visual);
        break;
      case 'shape':
        paintShape(frame, data);
        break;
      case 'hline':
        paintLevel(frame, data);
        break;
      case 'fill':
        paintFill(frame, data);
        break;
      case 'line':
        paintLine(frame, data);
        break;
      case 'linefill':
        paintLinefill(frame, visual);
        break;
      case 'box':
        paintBox(frame, data);
        break;
      case 'label':
        paintLabelVisual(frame, data);
        break;
      case 'polyline':
        paintPolyline(frame, data);
        break;
      case 'table':
        paintTableVisual(frame, data);
        break;
      default:
        break;
    }
  } finally {
    frame.ctx.restore();
  }
}
