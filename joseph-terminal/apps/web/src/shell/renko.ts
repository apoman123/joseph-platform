/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Renko brick display transform.
 *
 * Renko bricks are synthetic bars built from the raw bars of a series. They
 * are a rendering option only and must never feed signals, risk or order
 * prices; studies and scripts still see the raw bars, and every coordinate
 * that can reach an order keeps using the raw series.
 *
 * The rules mirror the Terminal's tested Renko implementation
 * (`crates/pine/src/natives/chart_bars.rs`):
 *
 * - Bricks sit on multiples of the box size from the first price walked
 *   (the anchor is `floor(price / size) * size`), so loading older history
 *   can move the whole grid.
 * - A brick up forms when price reaches the top of the last brick plus one
 *   box; a brick down when it reaches its bottom minus one box. A reversal
 *   therefore takes two boxes from the last close; the reversal amount is
 *   not user-tunable, matching the Rust builder.
 * - Each standard bar is walked open, low, high, close (open, high, low,
 *   close for a falling bar), so intra-bar extremes form bricks. Bars with
 *   non-finite prices are skipped, but their volume still counts.
 * - A brick's volume is the volume traded since the previous brick: the
 *   first brick a standard bar finishes holds it, later ones get none.
 * - Bricks carry no wicks: their high and low are the body edges.
 *
 * Two adaptations serve the chart renderer, which deduplicates by `timeMs`
 * and resolves time to whole seconds:
 *
 * - Each brick is stamped with the open time of the standard bar that
 *   finished it, advanced by one second per brick until stamps are strictly
 *   increasing (`max(bar.timeMs, previous stamp + 1000)`). Dense bars can
 *   therefore stamp bricks slightly after their source bar.
 * - A brick is `final` exactly when its source bar is: bricks finished by
 *   the still-trading bar stay provisional until it closes.
 */

import type {ChartBar} from '@joseph/chart-core';

/** Prices nearer than this to a box edge count as on it. */
const EPS = 1e-9;

/** Largest brick size the settings accept, in price units. */
export const MAX_BRICK_SIZE = 1e9;

/**
 * Whether a value is a usable brick size: a finite number above zero and
 * within the schema maximum.
 * @param value Candidate, e.g. a stored setting or parsed input.
 * @return True when the value may be a brick size.
 */
export function isValidRenkoBrickSize(value: unknown): value is number {
  return (
    typeof value === 'number' &&
    Number.isFinite(value) &&
    value > 0 &&
    value <= MAX_BRICK_SIZE
  );
}

/**
 * Builds the Renko bricks of one series.
 * @param bars Raw bars sorted by time (the feed layer's contract).
 * @param brickSize Box size in price units; finite and above zero.
 * @return Bricks in ascending order, stamped for the chart renderer; empty
 *     when no brick can form (too few bars, flat prices or a size no bar
 *     range crosses).
 * @throws RangeError When `brickSize` is not a usable box size.
 */
export function toRenkoBricks(
  bars: readonly ChartBar[],
  brickSize: number
): ChartBar[] {
  if (!isValidRenkoBrickSize(brickSize)) {
    throw new RangeError(`renko brick size must be above 0: ${brickSize}`);
  }
  const size = brickSize;
  const bricks: ChartBar[] = [];
  // The last brick's open and close (or the anchor twice).
  let last: [number, number] | null = null;
  // Stamp of the last brick, for the renderer's uniqueness rule.
  let lastStamp = -Infinity;
  // Volume traded since the last brick.
  let pendingVolume = 0;
  for (const bar of bars) {
    if (Number.isFinite(bar.volume)) pendingVolume += bar.volume;
    if (
      !Number.isFinite(bar.open) ||
      !Number.isFinite(bar.high) ||
      !Number.isFinite(bar.low) ||
      !Number.isFinite(bar.close)
    ) {
      continue;
    }
    const path =
      bar.close >= bar.open
        ? [bar.open, bar.low, bar.high, bar.close]
        : [bar.open, bar.high, bar.low, bar.close];
    // Whether the next brick of this bar holds the accumulated volume.
    let holdsVolume = true;
    /**
     * Appends one brick, stamped for the renderer, holding the volume
     * traded since the previous brick when it is this bar's first.
     * @param open Brick open, the edge price reversed or continued from.
     * @param close Brick close, one box from the open.
     */
    const emit = (open: number, close: number): void => {
      lastStamp = Math.max(bar.timeMs, lastStamp + 1000);
      const volume = holdsVolume ? pendingVolume : 0;
      pendingVolume = 0;
      holdsVolume = false;
      last = [open, close];
      bricks.push({
        timeMs: lastStamp,
        open,
        close,
        high: Math.max(open, close),
        low: Math.min(open, close),
        volume,
        final: bar.final,
      });
    };
    for (const price of path) {
      if (last === null) {
        const anchor = Math.floor(price / size + EPS) * size;
        last = [anchor, anchor];
      }
      const [open, close] = last;
      let top = Math.max(open, close);
      let bottom = Math.min(open, close);
      while (price >= top + size - EPS * size) {
        emit(top, top + size);
        top += size;
        bottom = top - size;
      }
      while (price <= bottom - size + EPS * size) {
        emit(bottom, bottom - size);
        bottom -= size;
      }
    }
  }
  return bricks;
}

/**
 * Derives a brick size when the user left the setting on auto: the nearest
 * nice step (1, 2 or 5 times a power of ten) of the mean true range of the
 * newest bars, so the first bricks are a sensible fraction of the
 * instrument's movement. The size is recomputed from the newest bars, so a
 * growing series can shift the grid, like TradingView's ATR boxes.
 * @param bars Raw bars sorted by time.
 * @return The derived size; 1 when no movement can be measured.
 */
export function autoRenkoBrickSize(bars: readonly ChartBar[]): number {
  const recent = bars.slice(-100);
  let sum = 0;
  let count = 0;
  let previousClose: number | null = null;
  for (const bar of recent) {
    if (
      !Number.isFinite(bar.open) ||
      !Number.isFinite(bar.high) ||
      !Number.isFinite(bar.low) ||
      !Number.isFinite(bar.close)
    ) {
      continue;
    }
    const range =
      previousClose === null
        ? bar.high - bar.low
        : Math.max(
            bar.high - bar.low,
            Math.abs(bar.high - previousClose),
            Math.abs(bar.low - previousClose)
          );
    if (Number.isFinite(range) && range >= 0) {
      sum += range;
      count += 1;
    }
    previousClose = bar.close;
  }
  if (count === 0 || sum <= 0) return 1;
  return niceStep(sum / count);
}

/**
 * Rounds a positive value to the nearest nice step: 1, 2 or 5 times a power
 * of ten.
 * @param value Positive measurement.
 * @return The nearest nice step in log space.
 */
function niceStep(value: number): number {
  if (!Number.isFinite(value) || value <= 0) return 1;
  const decade = Math.pow(10, Math.floor(Math.log10(value)));
  const factor = value / decade;
  const nice = factor < 1.5 ? 1 : factor < 3.5 ? 2 : factor < 7.5 ? 5 : 10;
  return nice * decade;
}
