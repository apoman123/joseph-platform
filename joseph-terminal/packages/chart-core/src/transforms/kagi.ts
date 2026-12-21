/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Kagi stroke display transform.
 *
 * A Kagi chart replaces the raw bars with vertical strokes: a stroke runs
 * from its open to its close and turns when price reverses by the reversal
 * threshold from its extreme. Each stroke becomes one bar without wicks, so
 * the chart draws strokes as candle bodies. Kagi is a rendering option only
 * and must never feed signals, risk or order prices; the chart keeps the
 * raw bars for every coordinate that can reach an order.
 *
 * The rules mirror `transform::kagi` in the pinned OpenTern source: the
 * first stroke starts at the first close and forms once price moves the
 * reversal threshold away from it; a stroke extends while price keeps
 * moving in its direction; a reversal stroke starts at the old close and
 * ends at the breaking close. The reversal threshold is OpenTern's box
 * size — the Kagi style passes the same shared box setting here. A stroke's
 * volume is the volume of the bars that shaped it: bars that extend it or
 * stay inside the threshold add to the last stroke, a new stroke carries
 * only its own bar's volume, and volume before the first stroke has
 * nowhere to land.
 *
 * Two adaptations serve the chart renderer, which deduplicates by `timeMs`
 * and resolves time to whole seconds, as in the Renko transform:
 *
 * - Each stroke is stamped with the open time of the standard bar that
 *   finished it, advanced by one second per stroke until stamps are
 *   strictly increasing (`max(bar.timeMs, previous stamp + 1000)`).
 * - A stroke is `final` exactly when the standard bar that shaped its
 *   prices is: strokes extended by the still-trading bar stay provisional
 *   until it closes. Bars whose close is not finite cannot shape a stroke;
 *   their volume still counts toward the last stroke.
 */

import type {ChartBar} from '../chart-port';

/**
 * Builds the Kagi strokes of one series.
 * @param bars Raw bars sorted by time (the feed layer's contract).
 * @param reversal Reversal threshold in price units; finite and above
 *     zero, as OpenTern requires it.
 * @return Strokes in ascending order, stamped for the chart renderer;
 *     empty when no stroke can form (no bars, no price moves the threshold
 *     away from the first close, or a threshold that is not a usable
 *     price).
 */
export function toKagiStrokes(
  bars: readonly ChartBar[],
  reversal: number
): ChartBar[] {
  const strokes: ChartBar[] = [];
  const first = bars.at(0);
  if (first === undefined || !Number.isFinite(reversal) || reversal <= 0) {
    return strokes;
  }
  // The first stroke starts at the first close, as OpenTern anchors it.
  const start = first.close;
  // Stamp of the last stroke, for the renderer's uniqueness rule.
  let lastStamp = -Infinity;
  for (const bar of bars) {
    const volume = Number.isFinite(bar.volume) ? bar.volume : 0;
    const last = strokes.at(-1);
    if (last === undefined) {
      if (!Number.isFinite(bar.close)) continue;
      if (Math.abs(bar.close - start) >= reversal) {
        lastStamp = Math.max(bar.timeMs, lastStamp + 1000);
        strokes.push({
          timeMs: lastStamp,
          open: start,
          close: bar.close,
          high: Math.max(start, bar.close),
          low: Math.min(start, bar.close),
          volume,
          final: bar.final,
        });
      }
      continue;
    }
    if (!Number.isFinite(bar.close)) {
      // A bar without a usable close cannot shape a stroke; its volume
      // still counts toward the stroke it touches.
      last.volume += volume;
      continue;
    }
    const up = last.close >= last.open;
    if ((up && bar.close > last.close) || (!up && bar.close < last.close)) {
      // Price keeps moving in the stroke's direction: it extends.
      last.close = bar.close;
      last.high = Math.max(last.open, bar.close);
      last.low = Math.min(last.open, bar.close);
      last.volume += volume;
      last.final = bar.final;
      continue;
    }
    if (Math.abs(last.close - bar.close) >= reversal) {
      // Price reversed by the threshold: a new stroke starts at the old
      // close and ends at this bar's close.
      const from = last.close;
      lastStamp = Math.max(bar.timeMs, lastStamp + 1000);
      strokes.push({
        timeMs: lastStamp,
        open: from,
        close: bar.close,
        high: Math.max(from, bar.close),
        low: Math.min(from, bar.close),
        volume,
        final: bar.final,
      });
      continue;
    }
    // Price stayed inside the threshold band: the volume still counts.
    last.volume += volume;
  }
  return strokes;
}
