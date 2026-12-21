/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Point & Figure display transform.
 *
 * A Point & Figure chart replaces the raw bars with columns of whole
 * boxes: a rising column of X boxes forms above the box of the first close
 * and extends while closes keep setting higher tops; a falling column of O
 * boxes forms below and extends while closes keep setting lower bottoms. A
 * reversal needs `reversal` boxes. Each column becomes one bar on the box
 * grid — an X column opens at its bottom box and closes at its top, an O
 * column the other way round — so the chart draws columns as candle bodies.
 * Point & Figure is a rendering option only and must never feed signals,
 * risk or order prices; the chart keeps the raw bars for every coordinate
 * that can reach an order.
 *
 * The rules mirror `transform::point_figure` in the pinned OpenTern
 * source: closes map to box levels by floor and ceil, the first column
 * forms once a close leaves the box of the first close, and a new column
 * carries only its own bar's volume. A column that extends keeps its stamp
 * and the summed volume of the bars that shaped it; a bar that changes
 * nothing adds its volume to the last column, and volume before the first
 * column has nowhere to land. Reversal counts below one count as one, as
 * OpenTern clamps them.
 *
 * Two adaptations serve the chart renderer, which deduplicates by
 * `timeMs` and resolves time to whole seconds, as in the Renko transform:
 *
 * - Each column is stamped with the open time of the standard bar that
 *   finished it, advanced by one second per column until stamps are
 *   strictly increasing (`max(bar.timeMs, previous stamp + 1000)`).
 * - A column is `final` exactly when the standard bar that shaped it is:
 *   columns extended by the still-trading bar stay provisional until it
 *   closes. Bars whose close is not finite cannot shape a column; their
 *   volume still counts toward the last column.
 */

import type {ChartBar} from '../chart-port';

/** Boxes a column reversal needs, OpenTern's `pnf_reversal` default. */
export const DEFAULT_PNF_REVERSAL = 3;

/**
 * Builds the Point & Figure columns of one series.
 * @param bars Raw bars sorted by time (the feed layer's contract).
 * @param boxSize Box size in price units; finite and above zero, as
 *     OpenTern requires it.
 * @param reversal Boxes a column reversal needs; values below one count
 *     as one, as OpenTern clamps them.
 * @return Columns in ascending order, stamped for the chart renderer and
 *     priced on the box grid; empty when no column can form (no bars, no
 *     close leaves the box of the first close, or a size that is not a
 *     usable price).
 */
export function toPointFigureColumns(
  bars: readonly ChartBar[],
  boxSize: number,
  reversal: number
): ChartBar[] {
  const columns: ChartBar[] = [];
  const first = bars.at(0);
  if (first === undefined || !Number.isFinite(boxSize) || boxSize <= 0) {
    return columns;
  }
  const rev = Number.isFinite(reversal) ? Math.max(1, Math.trunc(reversal)) : 1;
  // Box levels: floor for the level a close reaches, ceil for the level a
  // reversal breaks, as OpenTern maps closes.
  const level = (price: number): number => Math.floor(price / boxSize);
  const start = level(first.close);
  // The current column: whether it rises, plus its bottom and top box
  // levels. `rising` stays null before the first column forms.
  let rising: boolean | null = null;
  let bottom = 0;
  let top = 0;
  // Stamp of the last column, for the renderer's uniqueness rule.
  let lastStamp = -Infinity;
  for (const bar of bars) {
    const volume = Number.isFinite(bar.volume) ? bar.volume : 0;
    const last = columns.at(-1);
    if (!Number.isFinite(bar.close)) {
      // A bar without a usable close cannot shape a column; its volume
      // still counts toward the column it touches.
      if (last !== undefined) last.volume += volume;
      continue;
    }
    const floorLevel = level(bar.close);
    const ceilLevel = Math.ceil(bar.close / boxSize);
    if (rising === null) {
      // The first column forms once a close leaves the box of the first
      // close: a rising X column above it, a falling O column below it.
      let formedUp: boolean | null = null;
      let formedBottom = 0;
      let formedTop = 0;
      if (floorLevel > start) {
        formedUp = true;
        formedBottom = start;
        formedTop = floorLevel;
      } else if (ceilLevel < start) {
        formedUp = false;
        formedBottom = ceilLevel;
        formedTop = start;
      }
      if (formedUp === null) continue;
      rising = formedUp;
      bottom = formedBottom;
      top = formedTop;
      lastStamp = Math.max(bar.timeMs, lastStamp + 1000);
      columns.push(
        columnBar(lastStamp, rising, bottom, top, volume, bar.final, boxSize)
      );
      continue;
    }
    // The next column state and whether it starts a new column: a rising
    // X column extends while the floor close tops it and reverses into O
    // once the ceil close breaks the reversal amount below its top; the
    // mirror holds for falling columns.
    let nextUp: boolean | null = null;
    let nextBottom = 0;
    let nextTop = 0;
    let isNew = false;
    if (rising) {
      if (floorLevel > top) {
        nextUp = true;
        nextBottom = bottom;
        nextTop = floorLevel;
      } else if (ceilLevel <= top - rev) {
        nextUp = false;
        nextBottom = ceilLevel;
        nextTop = top - 1;
        isNew = true;
      }
    } else if (ceilLevel < bottom) {
      nextUp = false;
      nextBottom = ceilLevel;
      nextTop = top;
    } else if (floorLevel >= bottom + rev) {
      nextUp = true;
      nextBottom = bottom + 1;
      nextTop = floorLevel;
      isNew = true;
    }
    if (nextUp === null) {
      // Price stayed inside the reversal amount: the volume still counts.
      if (last !== undefined) last.volume += volume;
      continue;
    }
    rising = nextUp;
    bottom = nextBottom;
    top = nextTop;
    if (isNew || last === undefined) {
      lastStamp = Math.max(bar.timeMs, lastStamp + 1000);
      columns.push(
        columnBar(
          lastStamp,
          nextUp,
          nextBottom,
          nextTop,
          volume,
          bar.final,
          boxSize
        )
      );
    } else {
      // The column extends in place: it keeps its stamp and sums the
      // volume of the bars that shaped it.
      const grown = columnBar(
        last.timeMs,
        nextUp,
        nextBottom,
        nextTop,
        last.volume + volume,
        bar.final,
        boxSize
      );
      last.open = grown.open;
      last.close = grown.close;
      last.high = grown.high;
      last.low = grown.low;
      last.volume = grown.volume;
      last.final = grown.final;
    }
  }
  return columns;
}

/**
 * Builds one Point & Figure column bar on the box grid.
 * @param timeMs Stamp of the column.
 * @param up Whether the column rises: X columns rise, O columns fall.
 * @param bottom Bottom box level.
 * @param top Top box level.
 * @param volume Volume of the column.
 * @param final Finality of the column's latest shaping bar.
 * @param boxSize Box size in price units.
 * @return Column bar; an X column opens at its bottom box and closes at
 *     its top, an O column the other way round, as OpenTern draws them.
 */
function columnBar(
  timeMs: number,
  up: boolean,
  bottom: number,
  top: number,
  volume: number,
  final: boolean,
  boxSize: number
): ChartBar {
  const open = (up ? bottom : top) * boxSize;
  const close = (up ? top : bottom) * boxSize;
  return {
    timeMs,
    open,
    close,
    high: Math.max(open, close),
    low: Math.min(open, close),
    volume,
    final,
  };
}
