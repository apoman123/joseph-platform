/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Paints the plot series of a script result in every Pine
 * style: line (bridging `na`), linebr, stepline with and without diamonds,
 * steplinebr, histogram and columns from their base, area and areabr,
 * circles and cross (optionally joined). Each bar keeps its own color, a
 * `na` color hides that bar's segment, `offset` shifts the series by bars,
 * `show_last` keeps the newest bars and `trackprice` draws a dotted line at
 * the last value. Python plots carry only the legacy keys (`style`,
 * `color`, `width`, `offset`, `display`) and keep their look: their lines
 * break at missing values.
 */

import {
  dashFor,
  paintMarker,
  scaleAlpha,
  scriptColor,
  type CoordinateTransform,
} from '@joseph/chart-core';
import type {PlotSeries, PlotStyleSpec} from '@joseph/contracts';
import type {BarGrid} from './script-bars';

/** Pine plot styles the painter draws. */
export type PlotKind =
  | 'line'
  | 'linebr'
  | 'stepline'
  | 'stepline_diamond'
  | 'steplinebr'
  | 'histogram'
  | 'columns'
  | 'area'
  | 'areabr'
  | 'circles'
  | 'cross';

/** Legacy (Python and settings dialog) styles as Pine styles. */
const LEGACY_KINDS: Readonly<Record<string, PlotKind>> = {
  line: 'linebr',
  step: 'steplinebr',
  area: 'areabr',
  histogram: 'histogram',
  columns: 'columns',
  circles: 'circles',
  crosses: 'cross',
};

/** Pine styles that are drawn as plot series. */
const PINE_KINDS = new Set<string>([
  'line',
  'linebr',
  'stepline',
  'stepline_diamond',
  'steplinebr',
  'histogram',
  'columns',
  'area',
  'areabr',
  'circles',
  'cross',
]);

/** How one series is painted. */
export interface PlotLook {
  /** Style. */
  kind: PlotKind;
  /** Main color. */
  color: string;
  /** Line width in pixels. */
  width: number;
  /** Dash style of lines. */
  lineStyle: unknown;
  /** Bars the series is shifted by. */
  offset: number;
  /** Newest bars shown, or null for all. */
  showLast: number | null;
  /** Base of histograms, columns and areas. */
  base: number;
  /** Whether circles and crosses are joined by a line. */
  join: boolean;
  /** Whether a dotted line marks the last value. */
  trackprice: boolean;
  /** Whether the style comes from a Pine script. */
  pine: boolean;
}

/**
 * Reads a finite number.
 * @param value Untrusted value.
 * @return The number, or null.
 */
function finite(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) ? value : null;
}

/**
 * Returns whether a series' style draws it on the chart (rather than only
 * listing its values) and which flags apply.
 * @param style Series style.
 * @return True when the series is painted as a plot.
 */
export function drawsPlot(style: PlotStyleSpec): boolean {
  if (style.hidden === true || style.display === 'data_window') return false;
  if (Array.isArray(style.display_flags)) {
    if (!style.display_flags.includes('pane')) return false;
  }
  if (typeof style.pine_style === 'string') {
    return PINE_KINDS.has(style.pine_style);
  }
  return true;
}

/**
 * Resolves the look of a series.
 * @param style Series style (with the study's overrides applied).
 * @param override User color, or undefined.
 * @return Look.
 */
export function plotLook(
  style: PlotStyleSpec,
  override: string | undefined
): PlotLook {
  const pine = typeof style.pine_style === 'string';
  const kind: PlotKind =
    pine && PINE_KINDS.has(String(style.pine_style))
      ? (style.pine_style as PlotKind)
      : (LEGACY_KINDS[String(style.style)] ?? 'linebr');
  return {
    kind,
    color: scriptColor(override) ?? scriptColor(style.color) ?? '#5cb8e6',
    width: Math.min(10, Math.max(1, finite(style.width) ?? (pine ? 1 : 2))),
    lineStyle: style.line_style,
    offset: Math.round(finite(style.offset) ?? 0),
    showLast:
      finite(style.show_last) !== null && (finite(style.show_last) ?? 0) > 0
        ? Math.round(finite(style.show_last) ?? 0)
        : null,
    base: finite(style.histbase) ?? 0,
    join: style.join === true,
    trackprice: style.trackprice === true,
    pine,
  };
}

/** One bar of a series in pixels. */
interface PlotDot {
  /** X. */
  x: number;
  /** Y, or null for `na`. */
  y: number | null;
  /** Color, or null when the bar's color is `na`. */
  color: string | null;
}

/**
 * Projects a series onto the grid.
 * @param plot Series.
 * @param look Look.
 * @param grid Bar grid.
 * @param transform Frame transforms.
 * @param override User color, which replaces every bar's color.
 * @return Bars in order, from the first one shown.
 */
function project(
  plot: PlotSeries,
  look: PlotLook,
  grid: BarGrid,
  transform: CoordinateTransform,
  override: string | undefined
): PlotDot[] {
  const count = grid.times.length;
  const first = look.showLast === null ? 0 : Math.max(0, count - look.showLast);
  const dots: PlotDot[] = [];
  for (const point of plot.points) {
    const index = grid.indexOf(point.time_ms);
    if (index < first) continue;
    const x = grid.xAt(index + look.offset);
    if (x === null) continue;
    const value = finite(point.value);
    const y = value === null ? null : transform.priceToY(value);
    // A transparent bar color hides the bar like a `na` one.
    const literal =
      typeof point.color === 'string' && /^#[0-9a-f]{3,8}$/i.test(point.color);
    const color =
      point.hidden === true
        ? null
        : override !== undefined
          ? look.color
          : literal
            ? scriptColor(point.color)
            : look.color;
    dots.push({x, y, color});
  }
  return dots;
}

/**
 * Paints one plot series.
 * @param ctx Canvas context clipped to the pane.
 * @param transform Frame transforms.
 * @param grid Bar grid of the result.
 * @param plot Series.
 * @param style Series style.
 * @param override User color, or undefined.
 */
export function paintPlot(
  ctx: CanvasRenderingContext2D,
  transform: CoordinateTransform,
  grid: BarGrid,
  plot: PlotSeries,
  style: PlotStyleSpec,
  override: string | undefined
): void {
  const look = plotLook(style, override);
  const dots = project(plot, look, grid, transform, override);
  ctx.lineWidth = look.width;
  ctx.lineJoin = 'round';
  ctx.setLineDash(dashFor(look.lineStyle, look.width));
  switch (look.kind) {
    case 'histogram':
    case 'columns':
      paintBars(ctx, transform, grid, dots, look);
      break;
    case 'circles':
    case 'cross':
      if (look.join) paintLine(ctx, dots, look, false, false);
      for (const dot of dots) {
        if (dot.y === null || dot.color === null) continue;
        if (dot.x < -10 || dot.x > transform.width + 10) continue;
        paintMarker(
          ctx,
          look.kind === 'circles' ? 'circle' : 'cross',
          {x: dot.x, y: dot.y},
          look.kind === 'circles' ? look.width + 3 : look.width * 2 + 5,
          dot.color
        );
      }
      break;
    case 'area':
    case 'areabr':
      paintArea(ctx, transform, dots, look, look.kind === 'area');
      paintLine(ctx, dots, look, look.kind === 'area', false);
      break;
    case 'stepline':
    case 'steplinebr':
    case 'stepline_diamond':
      paintLine(ctx, dots, look, look.kind !== 'steplinebr', true);
      if (look.kind === 'stepline_diamond') {
        let previous: number | null = null;
        for (const dot of dots) {
          if (dot.y === null) continue;
          if (previous !== dot.y && dot.color !== null) {
            paintMarker(
              ctx,
              'diamond',
              {x: dot.x, y: dot.y},
              look.width + 6,
              dot.color
            );
          }
          previous = dot.y;
        }
      }
      break;
    default:
      paintLine(ctx, dots, look, look.kind === 'line', false);
      break;
  }
  if (look.trackprice) {
    const last = dots.findLast(dot => dot.y !== null);
    if (last && last.y !== null) {
      ctx.strokeStyle = last.color ?? look.color;
      ctx.lineWidth = 1;
      ctx.setLineDash([1, 3]);
      ctx.beginPath();
      ctx.moveTo(0, last.y);
      ctx.lineTo(transform.width, last.y);
      ctx.stroke();
      ctx.setLineDash([]);
    }
  }
}

/**
 * Strokes a line through the bars, segment by segment in each bar's color.
 * @param ctx Canvas context.
 * @param dots Projected bars.
 * @param look Look.
 * @param bridge Whether `na` values are bridged (`line`, `stepline`).
 * @param step Whether segments are steps.
 */
function paintLine(
  ctx: CanvasRenderingContext2D,
  dots: readonly PlotDot[],
  look: PlotLook,
  bridge: boolean,
  step: boolean
): void {
  let previous: {x: number; y: number} | null = null;
  let stroke: string | null = null;
  let open = false;
  const flush = () => {
    if (open) ctx.stroke();
    open = false;
  };
  for (const dot of dots) {
    if (dot.y === null) {
      if (!bridge) previous = null;
      continue;
    }
    const color = dot.color;
    if (previous && color !== null) {
      if (color !== stroke || !open) {
        flush();
        ctx.strokeStyle = color;
        stroke = color;
        ctx.beginPath();
        ctx.moveTo(previous.x, previous.y);
        open = true;
      }
      if (step) ctx.lineTo(dot.x, previous.y);
      ctx.lineTo(dot.x, dot.y);
    } else if (color === null) {
      flush();
    } else if (!previous) {
      // A lone bar between gaps still shows as a dot.
      flush();
      if (!bridge && look.width > 0) {
        ctx.fillStyle = color;
        ctx.fillRect(
          dot.x - look.width / 2,
          dot.y - look.width / 2,
          look.width,
          look.width
        );
      }
    }
    previous = {x: dot.x, y: dot.y};
  }
  flush();
}

/**
 * Paints histogram bars or columns from the base.
 * @param ctx Canvas context.
 * @param transform Frame transforms.
 * @param grid Bar grid.
 * @param dots Projected bars.
 * @param look Look.
 */
function paintBars(
  ctx: CanvasRenderingContext2D,
  transform: CoordinateTransform,
  grid: BarGrid,
  dots: readonly PlotDot[],
  look: PlotLook
): void {
  const base = transform.priceToY(look.base) ?? transform.height;
  const width =
    look.kind === 'columns'
      ? Math.max(1, grid.spacing * 0.7)
      : look.pine
        ? Math.max(1, Math.min(grid.spacing, look.width))
        : 4;
  for (const dot of dots) {
    if (dot.y === null || dot.color === null) continue;
    if (dot.x < -width || dot.x > transform.width + width) continue;
    ctx.fillStyle = dot.color;
    ctx.fillRect(
      dot.x - width / 2,
      Math.min(dot.y, base),
      width,
      Math.max(1, Math.abs(dot.y - base))
    );
  }
}

/**
 * Fills the area between the series and its base.
 * @param ctx Canvas context.
 * @param transform Frame transforms.
 * @param dots Projected bars.
 * @param look Look.
 * @param bridge Whether `na` values are bridged (`area`).
 */
function paintArea(
  ctx: CanvasRenderingContext2D,
  transform: CoordinateTransform,
  dots: readonly PlotDot[],
  look: PlotLook,
  bridge: boolean
): void {
  const base = transform.priceToY(look.base) ?? transform.height;
  const factor = look.pine ? 0.25 : 0.15;
  let previous: {x: number; y: number} | null = null;
  for (const dot of dots) {
    if (dot.y === null) {
      if (!bridge) previous = null;
      continue;
    }
    if (previous && dot.color !== null) {
      ctx.fillStyle = scaleAlpha(dot.color, factor);
      ctx.beginPath();
      ctx.moveTo(previous.x, base);
      ctx.lineTo(previous.x, previous.y);
      ctx.lineTo(dot.x, dot.y);
      ctx.lineTo(dot.x, base);
      ctx.closePath();
      ctx.fill();
    }
    previous = {x: dot.x, y: dot.y};
  }
}
