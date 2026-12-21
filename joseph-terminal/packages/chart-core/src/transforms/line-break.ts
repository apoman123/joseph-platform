/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Line Break display transform.
 *
 * A Line Break chart replaces the raw bars with lines stacked on closes: a
 * line continues the trend's direction when price moves beyond the last
 * line, and a reversal must break the extreme of the last `n` lines. Each
 * line becomes one bar without wicks, so the chart draws lines as candle
 * bodies. Line Break is a rendering option only and must never feed
 * signals, risk or order prices; the chart keeps the raw bars for every
 * coordinate that can reach an order.
 *
 * The rules mirror `transform::line_break` in the pinned OpenTern source:
 * the first line spans the first bar's body unless that bar is flat; a
 * continuing line spans the last close to the new close; a reversal line
 * starts at the last line's open and runs to the breaking close. A bar
 * that forms no line adds its volume to the last line, and volume before
 * the first line has nowhere to land. Line counts below one count as one,
 * as OpenTern clamps them.
 *
 * Two adaptations serve the chart renderer, which deduplicates by
 * `timeMs` and resolves time to whole seconds, as in the Renko transform:
 *
 * - Each line is stamped with the open time of the standard bar that
 *   finished it, advanced by one second per line until stamps are strictly
 *   increasing (`max(bar.timeMs, previous stamp + 1000)`).
 * - A line is `final` exactly when the standard bar that shaped it is:
 *   lines shaped by the still-trading bar stay provisional until it
 *   closes. Bars whose close is not finite cannot shape a line; their
 *   volume still counts toward the last line.
 */

import type {ChartBar} from '../chart-port';

/** Number of recent lines a reversal must break, OpenTern's default. */
export const DEFAULT_LINE_BREAK_LINES = 3;

/**
 * Builds the Line Break lines of one series.
 * @param bars Raw bars sorted by time (the feed layer's contract).
 * @param lines Number of recent lines a reversal must break; values below
 *     one count as one, as OpenTern clamps them.
 * @return Lines in ascending order, stamped for the chart renderer; empty
 *     when no bar spans a body (no bars, or every bar flat).
 */
export function toLineBreaks(
  bars: readonly ChartBar[],
  lines: number
): ChartBar[] {
  const breaks: ChartBar[] = [];
  const count = Number.isFinite(lines) ? Math.max(1, Math.trunc(lines)) : 1;
  // Stamp of the last line, for the renderer's uniqueness rule.
  let lastStamp = -Infinity;
  for (const bar of bars) {
    const volume = Number.isFinite(bar.volume) ? bar.volume : 0;
    const last = breaks.at(-1);
    if (last === undefined) {
      // The first line spans the first bar's body, unless it is flat.
      if (
        Number.isFinite(bar.close) &&
        Number.isFinite(bar.open) &&
        bar.close !== bar.open
      ) {
        lastStamp = Math.max(bar.timeMs, lastStamp + 1000);
        breaks.push({
          timeMs: lastStamp,
          open: bar.open,
          close: bar.close,
          high: Math.max(bar.open, bar.close),
          low: Math.min(bar.open, bar.close),
          volume,
          final: bar.final,
        });
      }
      continue;
    }
    if (!Number.isFinite(bar.close)) {
      // A bar without a usable close cannot shape a line; its volume
      // still counts toward the line it touches.
      last.volume += volume;
      continue;
    }
    const up = last.close >= last.open;
    // The recent window includes the last line itself.
    const recent = breaks.slice(Math.max(0, breaks.length - count));
    let high = -Infinity;
    let low = Infinity;
    for (const line of recent) {
      high = Math.max(high, line.high);
      low = Math.min(low, line.low);
    }
    let next: {open: number; close: number} | null = null;
    if (up) {
      if (bar.close > last.close) {
        next = {open: last.close, close: bar.close};
      } else if (bar.close < low) {
        // The reversal breaks the recent low: the line runs from the last
        // line's open to the breaking close.
        next = {open: last.open, close: bar.close};
      }
    } else if (bar.close < last.close) {
      next = {open: last.close, close: bar.close};
    } else if (bar.close > high) {
      next = {open: last.open, close: bar.close};
    }
    if (next === null) {
      // Price stayed inside the recent range: the volume still counts.
      last.volume += volume;
      continue;
    }
    lastStamp = Math.max(bar.timeMs, lastStamp + 1000);
    breaks.push({
      timeMs: lastStamp,
      open: next.open,
      close: next.close,
      high: Math.max(next.open, next.close),
      low: Math.min(next.open, next.close),
      volume,
      final: bar.final,
    });
  }
  return breaks;
}
