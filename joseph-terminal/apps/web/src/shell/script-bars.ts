/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The bars of a script result as a grid of x positions: bar
 * indices for `offset` and `show_last`, the pixel spacing of one bar, and
 * x positions past either end of the chart's bars (extrapolated, as
 * TradingView draws offset plots and drawings placed beyond the last bar).
 */

import type {CoordinateTransform} from '@joseph/chart-core';
import {
  TIMEFRAME_MS,
  type ScriptResult,
  type Timeframe,
} from '@joseph/contracts';

/** Bar positions of one result in one frame. */
export interface BarGrid {
  /** Bar start times, oldest first. */
  readonly times: readonly number[];
  /** Pixels between two bars. */
  readonly spacing: number;
  /**
   * Returns the index of a bar time.
   * @param timeMs Bar start.
   * @return Index, or -1 when the time is not a bar of the result.
   */
  indexOf(timeMs: number): number;
  /**
   * Returns the x of a bar index, extrapolated outside the bars.
   * @param index Bar index (may be negative or past the last bar).
   * @return X in CSS pixels, or null without bars or coordinates.
   */
  xAt(index: number): number | null;
  /**
   * Returns the x of a time, extrapolated past the last bar.
   * @param timeMs Time.
   * @return X in CSS pixels, or null.
   */
  xOfTime(timeMs: number): number | null;
}

/**
 * Collects the bar times of a result: the longest plot's points, else the
 * closed bars it lists.
 * @param result Script result.
 * @return Sorted unique times.
 */
export function resultTimes(result: ScriptResult): number[] {
  let longest: ReadonlyArray<{time_ms: number}> = [];
  for (const plot of result.plots) {
    if (plot.points.length > longest.length) longest = plot.points;
  }
  const times = longest.length
    ? longest.map(point => point.time_ms)
    : Object.keys(result.bar_closes ?? {}).map(Number);
  return [...new Set(times.filter(Number.isFinite))].sort((a, b) => a - b);
}

/**
 * Builds the bar grid of a result for one frame.
 * @param result Script result.
 * @param transform Frame transforms.
 * @param times Bar times (defaults to `resultTimes(result)`).
 * @return Grid.
 */
export function barGrid(
  result: ScriptResult,
  transform: CoordinateTransform,
  times: readonly number[] = resultTimes(result)
): BarGrid {
  const index = new Map<number, number>();
  times.forEach((time, i) => void index.set(time, i));
  const barMs = TIMEFRAME_MS[result.tf as Timeframe] ?? 60_000;
  const last = times.length - 1;
  const lastX = last >= 0 ? transform.timeToX(times[last] ?? 0) : null;
  const previousX = last >= 1 ? transform.timeToX(times[last - 1] ?? 0) : null;
  const nextX =
    last >= 0 ? transform.timeToX((times[last] ?? 0) + barMs) : null;
  const measured =
    lastX !== null && previousX !== null
      ? lastX - previousX
      : lastX !== null && nextX !== null
        ? nextX - lastX
        : 6;
  const spacing = Number.isFinite(measured) && measured > 0 ? measured : 6;
  const xAt = (i: number): number | null => {
    if (last < 0) return null;
    if (i >= 0 && i <= last) return transform.timeToX(times[i] ?? 0);
    if (i > last) return lastX === null ? null : lastX + (i - last) * spacing;
    const firstX = transform.timeToX(times[0] ?? 0);
    return firstX === null ? null : firstX + i * spacing;
  };
  return {
    times,
    spacing,
    indexOf: timeMs => index.get(timeMs) ?? -1,
    xAt,
    xOfTime: timeMs => {
      const at = index.get(timeMs);
      if (at !== undefined) return xAt(at);
      const end = times[last];
      if (end !== undefined && timeMs > end && lastX !== null) {
        return lastX + ((timeMs - end) / barMs) * spacing;
      }
      return transform.timeToX(timeMs);
    },
  };
}
