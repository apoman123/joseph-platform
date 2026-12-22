/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview A strategy's execution marks on the price chart, as
 * TradingView draws them: an arrow at each fill's price, buys below
 * pointing up and sells above pointing down, labelled with the signal
 * names and the signed quantity. Entries take the long or short colour,
 * exits the exit colour, and a reversal (the close and the new entry in
 * one fill group) is one arrow with the total quantity and both signals.
 * The marks are their own canvas layer, separate from the script's plots
 * and drawings.
 */

import type {CanvasLayer, CoordinateTransform} from '@joseph/chart-core';
import type {BacktestFill, StrategyMarksStyle} from '@joseph/contracts';
import {getActiveIntlTag} from '@joseph/i18n';

/** One arrow on the chart. */
export interface ExecutionMark {
  /** Bar start of the fill, UTC ms. */
  timeMs: number;
  /** Fill price. */
  price: number;
  /** Whether the arrow buys (points up from below). */
  buy: boolean;
  /** Entry, exit, or a reversal (exit and entry in one). */
  kind: 'entry' | 'exit' | 'reversal';
  /** Signed contracts: positive bought. */
  qty: number;
  /** Signal names, exit first for a reversal. */
  signals: string[];
}

/**
 * Returns a fill's signal: its comment, else its order id.
 * @param fill Fill.
 * @return Signal name.
 */
function signalOf(fill: BacktestFill): string {
  return fill.comment || fill.id;
}

/**
 * Builds the marks of a run's fills; a reversal's closing fill and the
 * entry that names it (`reversal_close`) become one mark.
 * @param fills Fills in order.
 * @param atMs Replay cursor: fills of bars at or after it are left out;
 *     null shows them all.
 * @return Marks in fill order.
 */
export function buildMarks(
  fills: readonly BacktestFill[],
  atMs: number | null = null
): ExecutionMark[] {
  const merged = new Set<number>();
  for (const fill of fills) {
    if (fill.reversal_close !== undefined) merged.add(fill.reversal_close);
  }
  const marks: ExecutionMark[] = [];
  fills.forEach((fill, index) => {
    if (merged.has(index)) return;
    if (atMs !== null && fill.time_ms >= atMs) return;
    const closing =
      fill.reversal_close === undefined
        ? undefined
        : fills[fill.reversal_close];
    if (closing) {
      marks.push({
        timeMs: fill.time_ms,
        price: fill.price,
        buy: fill.qty > 0,
        kind: 'reversal',
        qty: fill.qty + closing.qty,
        signals: [...new Set([signalOf(closing), signalOf(fill)])],
      });
      return;
    }
    marks.push({
      timeMs: fill.time_ms,
      price: fill.price,
      buy: fill.qty > 0,
      kind: fill.exit ? 'exit' : 'entry',
      qty: fill.qty,
      signals: [signalOf(fill)],
    });
  });
  return marks;
}

/**
 * Formats a signed quantity as TradingView labels it.
 * @param qty Signed contracts.
 * @param locale BCP-47 tag for the decimal separator; grouping stays
 *     off. Defaults to the active interface locale.
 * @return Text such as `+1` or `−0.25`.
 */
export function formatMarkQty(
  qty: number,
  locale = getActiveIntlTag()
): string {
  const text = new Intl.NumberFormat(locale, {
    maximumFractionDigits: 6,
    useGrouping: false,
  }).format(Math.abs(qty));
  return `${qty < 0 ? '−' : '+'}${text}`;
}

/**
 * Returns the label lines of a mark under a style.
 * @param mark Mark.
 * @param style Mark style.
 * @return Lines nearest the arrow last.
 */
export function markLabel(
  mark: ExecutionMark,
  style: StrategyMarksStyle
): string[] {
  return [
    ...(style.signal_labels ? mark.signals : []),
    ...(style.quantities ? [formatMarkQty(mark.qty)] : []),
  ];
}

/**
 * Returns a mark's colour.
 * @param mark Mark.
 * @param style Mark style.
 * @return CSS hex colour.
 */
export function markColor(
  mark: ExecutionMark,
  style: StrategyMarksStyle
): string {
  if (mark.kind === 'exit') return style.exit_color;
  return mark.buy ? style.long_color : style.short_color;
}

/** Arrow length in CSS pixels. */
const ARROW = 18;

/** Line height of the labels. */
const LINE = 12;

/**
 * Paints marks with a canvas context.
 * @param ctx Canvas context of the price pane.
 * @param transform Pane transforms.
 * @param marks Marks.
 * @param style Mark style.
 */
export function paintMarks(
  ctx: CanvasRenderingContext2D,
  transform: CoordinateTransform,
  marks: readonly ExecutionMark[],
  style: StrategyMarksStyle
): void {
  if (!style.trades) return;
  ctx.save();
  ctx.lineWidth = 2;
  ctx.setLineDash([]);
  ctx.font = '11px sans-serif';
  ctx.textAlign = 'center';
  for (const mark of marks) {
    const x = transform.timeToX(mark.timeMs);
    const y = transform.priceToY(mark.price);
    if (x === null || y === null) continue;
    // Buys sit below the price pointing up, sells above pointing down.
    const sign = mark.buy ? 1 : -1;
    const color = markColor(mark, style);
    ctx.strokeStyle = color;
    ctx.fillStyle = color;
    ctx.beginPath();
    ctx.moveTo(x, y + sign * ARROW);
    ctx.lineTo(x, y + sign * 4);
    ctx.stroke();
    ctx.beginPath();
    ctx.moveTo(x, y);
    ctx.lineTo(x - 5, y + sign * 7);
    ctx.lineTo(x + 5, y + sign * 7);
    ctx.closePath();
    ctx.fill();
    const lines = markLabel(mark, style);
    ctx.textBaseline = mark.buy ? 'top' : 'bottom';
    lines.forEach((line, i) => {
      // Lines stack away from the arrow; the last one is nearest to it.
      const offset = ARROW + 3 + (lines.length - 1 - i) * LINE;
      ctx.fillText(line, x, y + sign * offset);
    });
  }
  ctx.restore();
}

/**
 * Returns a canvas layer drawing a strategy's marks.
 * @param id Layer id.
 * @param marks Marks.
 * @param style Mark style.
 * @return Layer drawn above the script's own plots.
 */
export function marksLayer(
  id: string,
  marks: readonly ExecutionMark[],
  style: StrategyMarksStyle
): CanvasLayer {
  return {
    id,
    zIndex: 40,
    draw(ctx, transform) {
      paintMarks(ctx, transform, marks, style);
    },
  };
}
