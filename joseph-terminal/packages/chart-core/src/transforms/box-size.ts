/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Automatic box size for the Kagi and Point & Figure
 * transforms.
 *
 * Neither transform has a box size setting of its own, so both derive the
 * size the way OpenTern does while the shared box setting is unset: the ATR
 * of the raw bars, the true range smoothed by Wilder's recursive moving
 * average (RMA) over OpenTern's default length of 14 bars. A history too
 * short for the smoothing, prices that are not finite, or a result that is
 * not a usable positive price fall back to one percent of the last close
 * (never below 1e-9), or 1 when the series is empty. This mirrors
 * `transform::atr` in the pinned OpenTern source; the Renko transform's
 * automatic size is a separate derivation in the feed layer.
 */

import type {ChartBar} from '../chart-port';

/** ATR length in bars, OpenTern's `atr_length` default. */
const ATR_LENGTH = 14;

/**
 * Derives an automatic box size from the raw bars: the ATR of the series,
 * the true range smoothed by Wilder's recursive moving average.
 * @param bars Raw bars sorted by time.
 * @return A finite positive box size in price units.
 */
export function autoBoxSize(bars: readonly ChartBar[]): number {
  const last = bars.at(-1);
  const fallback =
    last === undefined
      ? 1
      : Number.isFinite(last.close)
        ? Math.max(Math.abs(last.close) * 0.01, 1e-9)
        : 1e-9;
  if (bars.length <= ATR_LENGTH) {
    return fallback;
  }
  const weight = 1 / ATR_LENGTH;
  // The seed of the smoothing is the mean true range of the first bars.
  let value = 0;
  let previousClose = Number.NaN;
  let index = 0;
  for (const bar of bars) {
    const range =
      index === 0
        ? bar.high - bar.low
        : Math.max(
            bar.high - bar.low,
            Math.abs(bar.high - previousClose),
            Math.abs(bar.low - previousClose)
          );
    previousClose = bar.close;
    if (index < ATR_LENGTH) {
      value += range;
      if (index === ATR_LENGTH - 1) {
        value /= ATR_LENGTH;
      }
    } else {
      value = weight * range + (1 - weight) * value;
    }
    index += 1;
  }
  return Number.isFinite(value) && value > 0 ? value : fallback;
}
