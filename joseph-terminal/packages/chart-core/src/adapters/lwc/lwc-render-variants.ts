/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Render-variant chart styles the library cannot draw itself:
 * the hollow candle colours per bar, and the canvas paint of the baseline
 * (the close line split at a level a share of the pane's height from the
 * bottom) and the high-low variant (one vertical bar per bar). The semantics
 * mirror OpenTern's `draw_series` for these styles.
 */

import {barRises} from '../../appearance';
import type {
  ChartAppearance,
  ChartAppearanceColors,
  ChartBar,
  CoordinateTransform,
} from '../../chart-port';
import {withAlpha} from '../../theme';
import {TRANSPARENT} from './lwc-chart-options';

/**
 * The baseline level as a share of the pane's height from the bottom,
 * OpenTern's default; a chart setting for it comes with the settings batch.
 */
export const BASELINE_LEVEL_PERCENT = 50;

/** Opacity of the band fills between the close line and the level. */
const BASELINE_FILL_ALPHA = 0.28;

/** Dash of the dotted level line, in pixels. */
const BASELINE_DASH = [1, 3];

/** Colour of the dotted level line (OpenTern's grey, softened). */
const BASELINE_REFERENCE_COLOR = withAlpha('#808080', 0.7);

/** A point of a render variant in CSS pixels. */
export interface VariantPoint {
  /** X from the left edge of the plot area. */
  x: number;
  /** Y from the top of the price pane. */
  y: number;
}

/** Per-point colours of a hollow candle. */
export interface HollowCandleColors {
  /** Body fill; transparent for a hollow bar. */
  color: string;
  /** Body border. */
  borderColor: string;
  /** Wick. */
  wickColor: string;
}

/**
 * Returns the hollow candle colours of a bar: OpenTern makes a bar hollow
 * when its close is strictly above its own open, outlines it and leaves the
 * body empty; every other bar is filled like a plain candle. The border and
 * wick follow the chart's colouring rule (its own open, or the previous
 * close), and a border the same colour as the fill stays invisible, as
 * OpenTern skips it.
 * @param bar Bar.
 * @param previous Previous bar, or null for the first.
 * @param look Appearance.
 * @return Body, border and wick colours.
 */
export function hollowCandleColors(
  bar: ChartBar,
  previous: ChartBar | null,
  look: ChartAppearance
): HollowCandleColors {
  const c = look.colors;
  const rises = barRises(bar, previous, look.colorOnPreviousClose);
  const wickColor = rises ? c.wickUp : c.wickDown;
  if (bar.close > bar.open) {
    // Hollow: an outlined body, so the border always shows.
    return {
      color: TRANSPARENT,
      borderColor: rises ? c.borderUp : c.borderDown,
      wickColor,
    };
  }
  const body = rises ? c.up : c.down;
  let borderColor: string;
  if (look.bordersVisible) {
    borderColor = rises ? c.borderUp : c.borderDown;
  } else {
    borderColor = look.bodyVisible ? body : TRANSPARENT;
  }
  return {
    color: look.bodyVisible ? body : TRANSPARENT,
    borderColor,
    wickColor,
  };
}

/**
 * Splits a line segment at the baseline level when it crosses it, as
 * OpenTern does before filling and colouring each piece. A near-flat
 * crossing stays whole (OpenTern's 1e-3 epsilon).
 * @param a First point.
 * @param b Second point.
 * @param baseY Y of the level in CSS pixels.
 * @return One segment while both points share a side, two split at the
 *     crossing otherwise.
 */
export function splitAtBaseline(
  a: VariantPoint,
  b: VariantPoint,
  baseY: number
): Array<[VariantPoint, VariantPoint]> {
  const aUp = a.y <= baseY;
  const bUp = b.y <= baseY;
  if (aUp === bUp || Math.abs(b.y - a.y) <= 1e-3) return [[a, b]];
  const t = (baseY - a.y) / (b.y - a.y);
  const middle = {x: a.x + (b.x - a.x) * t, y: baseY};
  return [
    [a, middle],
    [middle, b],
  ];
}

/** Options of the baseline paint. */
export interface BaselineVariantOptions {
  /** Visible bars, in time order. */
  bars: readonly ChartBar[];
  /** Transform of this frame. */
  transform: CoordinateTransform;
  /** Chart colours; up and down drive the line and the fills. */
  colors: ChartAppearanceColors;
  /** Width of the close line. */
  lineWidth: number;
}

/**
 * Paints the baseline variant: the close line split at a level a share of
 * the pane's height from the bottom, the band between line and level filled,
 * and the level itself dotted (OpenTern's Baseline). One pass for the band
 * fills, then one polyline per run of one side, as OpenTern draws them.
 * @param ctx Context in CSS pixels.
 * @param options Variant options.
 */
export function drawBaselineVariant(
  ctx: CanvasRenderingContext2D,
  options: BaselineVariantOptions
): void {
  const {bars, transform, colors, lineWidth} = options;
  const baseY = transform.height * (1 - BASELINE_LEVEL_PERCENT / 100);
  const points: VariantPoint[] = [];
  for (const bar of bars) {
    const x = transform.timeToX(bar.timeMs);
    const y = transform.priceToY(bar.close);
    if (x === null || y === null) continue;
    points.push({x, y});
  }
  ctx.save();
  const upFill = withAlpha(colors.up, BASELINE_FILL_ALPHA);
  const downFill = withAlpha(colors.down, BASELINE_FILL_ALPHA);
  const runs: Array<{points: VariantPoint[]; up: boolean}> = [];
  let current: {points: VariantPoint[]; up: boolean} | null = null;
  for (let i = 1; i < points.length; i += 1) {
    const a = points[i - 1];
    const b = points[i];
    if (!a || !b) continue;
    for (const [u, v] of splitAtBaseline(a, b, baseY)) {
      const up = (u.y + v.y) / 2 <= baseY;
      ctx.fillStyle = up ? upFill : downFill;
      ctx.beginPath();
      ctx.moveTo(u.x, u.y);
      ctx.lineTo(v.x, v.y);
      ctx.lineTo(v.x, baseY);
      ctx.lineTo(u.x, baseY);
      ctx.closePath();
      ctx.fill();
      if (!current || current.up !== up) {
        current = {points: [u], up};
        runs.push(current);
      } else {
        current.points.push(v);
      }
    }
  }
  ctx.lineWidth = lineWidth;
  for (const run of runs) {
    ctx.strokeStyle = run.up ? colors.up : colors.down;
    ctx.beginPath();
    const [head, ...tail] = run.points;
    if (head) ctx.moveTo(head.x, head.y);
    for (const point of tail) {
      ctx.lineTo(point.x, point.y);
    }
    ctx.stroke();
  }
  if (transform.height > 0) {
    ctx.strokeStyle = BASELINE_REFERENCE_COLOR;
    ctx.lineWidth = 1;
    ctx.setLineDash(BASELINE_DASH);
    ctx.beginPath();
    ctx.moveTo(0, baseY);
    ctx.lineTo(transform.width, baseY);
    ctx.stroke();
  }
  ctx.restore();
}

/** Options of the high-low paint. */
export interface HighLowVariantOptions {
  /** Visible bars, in time order. */
  bars: readonly ChartBar[];
  /** Transform of this frame. */
  transform: CoordinateTransform;
  /** Colour of every bar (OpenTern uses the line colour). */
  color: string;
  /** Bar slot width in CSS pixels. */
  spacingPx: number;
}

/**
 * Paints the high-low variant: one vertical bar per bar from its high to its
 * low, 70% of the slot wide once the slot reaches 3 px and a pixel high at
 * least (OpenTern's HighLow).
 * @param ctx Context in CSS pixels.
 * @param options Variant options.
 */
export function drawHighLowVariant(
  ctx: CanvasRenderingContext2D,
  options: HighLowVariantOptions
): void {
  const {bars, transform, color, spacingPx} = options;
  const width =
    spacingPx >= 3
      ? Math.max(Math.round(spacingPx * 0.7), 1)
      : Math.max(spacingPx, 1);
  ctx.save();
  ctx.fillStyle = color;
  for (const bar of bars) {
    const x = transform.timeToX(bar.timeMs);
    const yHigh = transform.priceToY(bar.high);
    const yLow = transform.priceToY(bar.low);
    if (x === null || yHigh === null || yLow === null) continue;
    const top = Math.min(yHigh, yLow);
    // A flat bar still shows as a pixel, as OpenTern's minimum height.
    const height = Math.max(Math.abs(yLow - yHigh), 1);
    ctx.fillRect(x - width / 2, top, width, height);
  }
  ctx.restore();
}
