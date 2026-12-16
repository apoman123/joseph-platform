/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pure geometry behind the backtest analytics charts: the
 * terminal's generic (non-LWC) chart stack is hand-written SVG, so the
 * scale, tick, path and hover-hit math lives here as testable functions.
 * Series are `[timestamp ms, value]` pairs, oldest first, per the frozen
 * contract.
 */

import type {SeriesPoint} from './contract';

/** A y-coordinate mapper for one chart plot area. */
export type VerticalScale = (value: number) => number;

/**
 * Returns the value extent of a series, optionally ignoring the log-illegal
 * non-positive values.
 * @param points Series points.
 * @param log Whether the chart renders on a log scale.
 * @return `{min, max}`; `{min: 0, max: 1}` for an empty selection.
 */
export function valueExtent(
  points: readonly SeriesPoint[],
  log: boolean
): {min: number; max: number} {
  let min = Infinity;
  let max = -Infinity;
  for (const point of points) {
    const value = point[1];
    if (!Number.isFinite(value)) continue;
    if (log && value <= 0) continue;
    if (value < min) min = value;
    if (value > max) max = value;
  }
  if (min === Infinity || max === -Infinity) return {min: 0, max: 1};
  return {min, max};
}

/**
 * Builds the y mapper of one plot area: the maximum at the top, the
 * minimum at the bottom, on a linear or log10 scale. A degenerate extent
 * expands so the line stays visible.
 * @param min Lowest plotted value.
 * @param max Highest plotted value.
 * @param height Plot height in viewBox units.
 * @param log Whether to map on log10 (all values must be positive).
 * @return The y mapper.
 */
export function yScale(
  min: number,
  max: number,
  height: number,
  log: boolean
): VerticalScale {
  let lo = min;
  let hi = max;
  if (hi <= lo) {
    hi = lo + 1;
    if (log && lo <= 0) lo = 0.1;
  }
  if (log) {
    const loLog = Math.log10(Math.max(lo, Number.MIN_VALUE));
    const hiLog = Math.log10(hi);
    const span = hiLog - loLog || 1;
    return (value: number) =>
      height -
      ((Math.log10(Math.max(value, Number.MIN_VALUE)) - loLog) / span) * height;
  }
  const span = hi - lo || 1;
  return (value: number) => height - ((value - lo) / span) * height;
}

/**
 * Returns whether every finite value of every series is positive, the
 * precondition for a log scale.
 * @param series Series to check.
 * @return True when a log scale is allowed.
 */
export function logAllowed(
  series: ReadonlyArray<readonly SeriesPoint[]>
): boolean {
  for (const points of series) {
    for (const point of points) {
      if (!Number.isFinite(point[1])) continue;
      if (point[1] <= 0) return false;
    }
  }
  return true;
}

/**
 * Returns the x coordinate of one series index, spread evenly across the
 * plot width.
 * @param index Zero-based index.
 * @param count Number of points in the series.
 * @param width Plot width in viewBox units.
 * @return The x coordinate.
 */
export function xAt(index: number, count: number, width: number): number {
  if (count <= 1) return width / 2;
  return (index / (count - 1)) * width;
}

/**
 * Builds an SVG polyline `points` attribute from a series.
 * @param points Series points.
 * @param width Plot width in viewBox units.
 * @param toY The y mapper.
 * @return The points attribute; empty when the series has no finite value.
 */
export function polyline(
  points: readonly SeriesPoint[],
  width: number,
  toY: VerticalScale
): string {
  const parts: string[] = [];
  let index = 0;
  for (const point of points) {
    const value = point[1];
    if (Number.isFinite(value)) {
      parts.push(
        `${xAt(index, points.length, width).toFixed(2)},${toY(value).toFixed(2)}`
      );
    }
    index += 1;
  }
  return parts.join(' ');
}

/**
 * Builds an SVG area path closing at a baseline: along the series, then
 * back along `yBaseline`. Used by the drawdown underwater chart.
 * @param points Series points.
 * @param width Plot width in viewBox units.
 * @param toY The y mapper.
 * @param baselineValue The value the baseline sits at (0 for drawdowns).
 * @return The path `d` attribute; empty when the series has no finite
 *     value.
 */
export function areaPath(
  points: readonly SeriesPoint[],
  width: number,
  toY: VerticalScale,
  baselineValue: number
): string {
  const finite = points.filter(point => Number.isFinite(point[1]));
  if (finite.length === 0) return '';
  const base = toY(baselineValue).toFixed(2);
  const parts: string[] = [];
  finite.forEach((point, i) => {
    const x = xAt(i, finite.length, width).toFixed(2);
    parts.push(`${i === 0 ? 'M' : 'L'}${x},${toY(point[1]).toFixed(2)}`);
  });
  const lastX = xAt(finite.length - 1, finite.length, width).toFixed(2);
  parts.push(`L${lastX},${base}`);
  parts.push('Z');
  return parts.join(' ');
}

/**
 * Returns the series point at one index, or a non-finite placeholder when
 * the index is out of range (the formatters render it as a dash).
 * @param points Series points.
 * @param index Zero-based index.
 * @return The point, never undefined.
 */
export function pointAt(
  points: readonly SeriesPoint[],
  index: number
): SeriesPoint {
  return points.at(index) ?? ([Number.NaN, Number.NaN] as const);
}

/**
 * Returns the index of the series point nearest a horizontal hover ratio.
 * @param points Series points.
 * @param ratio Hover position across the plot, 0..1.
 * @return The nearest index, clamped to the series.
 */
export function nearestIndex(
  points: readonly SeriesPoint[],
  ratio: number
): number {
  if (points.length === 0) return 0;
  const clamped = Math.min(1, Math.max(0, ratio));
  return Math.min(points.length - 1, Math.round(clamped * (points.length - 1)));
}

/**
 * Returns "nice" tick values spanning an extent: a 1/2/5-stepped round
 * number, at most `count` ticks.
 * @param min Lowest value.
 * @param max Highest value.
 * @param count Maximum number of ticks.
 * @return Tick values, ascending; empty for a degenerate extent.
 */
export function ticks(min: number, max: number, count: number): number[] {
  if (!(max > min)) return [];
  const rough = (max - min) / Math.max(1, count);
  const magnitude = 10 ** Math.floor(Math.log10(rough));
  const step =
    rough / magnitude >= 5
      ? 5 * magnitude
      : rough / magnitude >= 2
        ? 2 * magnitude
        : magnitude;
  const result: number[] = [];
  const start = Math.ceil(min / step) * step;
  for (
    let value = start;
    value <= max + step / 1e6 && result.length < count;
    value += step
  ) {
    result.push(Number(value.toFixed(10)));
  }
  return result;
}

/**
 * Formats a series timestamp as a UTC date for chart labels and tooltips.
 * @param ms Epoch milliseconds.
 * @return `YYYY-MM-DD`.
 */
export function dateLabel(ms: number): string {
  if (!Number.isFinite(ms)) return '';
  return new Date(ms).toISOString().slice(0, 10);
}

/**
 * Returns the UTC month key (`YYYY-MM`) of a timestamp, or null when the
 * timestamp is not finite.
 * @param ms Epoch milliseconds.
 * @return The month key.
 */
export function monthKey(ms: number): string | null {
  if (!Number.isFinite(ms)) return null;
  return new Date(ms).toISOString().slice(0, 7);
}
