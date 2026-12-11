/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The quick measure (the Measure tool and Shift+drag with
 * the pointer): the change, percent and ticks between two points, the bars
 * and time between them and the volume traded, as TradingView and
 * OpenTern show it (`crates/app/src/chart/draw.rs` `paint_measure`). A
 * measure is never saved; it goes on the next press.
 */

import {Decimal, type DrawingAnchor} from '@joseph/contracts';
import type {PixelTransform, SnapBar} from './surface';

/** Measures of the span between two points. */
export interface MeasureStats {
  /** Second price minus first price. */
  change: number;
  /** Change as a percent of the first price (0 when it is 0). */
  percent: number;
  /** Change in ticks, or null without a tick size. */
  ticks: number | null;
  /** Bars from the first point to the second (negative backwards). */
  bars: number;
  /** Time between the points in milliseconds (never negative). */
  spanMs: number;
  /** Volume of the bars spanned, or null when no bar has a volume. */
  volume: number | null;
  /** Whether the second price is at or above the first. */
  up: boolean;
}

/** Colour of a rising measure (TradingView's blue). */
export const MEASURE_UP_COLOR = '#2962ff';

/** Colour of a falling measure (TradingView's red). */
export const MEASURE_DOWN_COLOR = '#f23645';

/**
 * Returns the fractional bar index of a time: whole numbers at bar starts,
 * interpolated between bars and extrapolated by the bar duration outside
 * the loaded bars, so spans over session gaps count session bars.
 * @param bars Bars sorted by start time.
 * @param timeMs Time (UTC epoch ms).
 * @param durationMs Bar duration in milliseconds.
 * @return Fractional index.
 */
export function barIndexAt(
  bars: readonly SnapBar[],
  timeMs: number,
  durationMs: number
): number {
  const step = durationMs > 0 ? durationMs : 1;
  const first = bars[0];
  const last = bars[bars.length - 1];
  if (!first || !last) return timeMs / step;
  if (timeMs <= first.timeMs) return (timeMs - first.timeMs) / step;
  if (timeMs >= last.timeMs) {
    return bars.length - 1 + (timeMs - last.timeMs) / step;
  }
  let lo = 0;
  let hi = bars.length - 1;
  // Largest index whose bar starts at or before the time.
  while (hi - lo > 1) {
    const mid = (lo + hi) >> 1;
    if ((bars[mid]?.timeMs ?? 0) <= timeMs) lo = mid;
    else hi = mid;
  }
  const start = bars[lo]?.timeMs ?? timeMs;
  const next = bars[lo + 1]?.timeMs ?? start + step;
  return lo + (timeMs - start) / Math.max(1, next - start);
}

/**
 * Computes the measures between two points.
 * @param a First point.
 * @param b Second point.
 * @param bars Bars sorted by start time (volume is optional).
 * @param durationMs Bar duration in milliseconds.
 * @param tickSize Tick size as a decimal string, or null.
 * @return Measures.
 */
export function measureStats(
  a: DrawingAnchor,
  b: DrawingAnchor,
  bars: readonly SnapBar[],
  durationMs: number,
  tickSize: string | null
): MeasureStats {
  const from = Number(a.price);
  const to = Number(b.price);
  const change = to - from;
  const tick = tickSize === null ? 0 : Number(tickSize);
  const i0 = barIndexAt(bars, a.time_ms, durationMs);
  const i1 = barIndexAt(bars, b.time_ms, durationMs);
  const lo = Math.max(0, Math.round(Math.min(i0, i1)));
  const hi = Math.min(bars.length - 1, Math.round(Math.max(i0, i1)));
  let volume = 0;
  let counted = false;
  for (let i = lo; i <= hi; i += 1) {
    const value = bars[i]?.volume;
    if (typeof value === 'number' && Number.isFinite(value)) {
      volume += value;
      counted = true;
    }
  }
  return {
    change,
    percent: from !== 0 ? (change / from) * 100 : 0,
    ticks: tick > 0 ? Math.round(change / tick) : null,
    bars: Math.round(i1 - i0),
    spanMs: Math.abs(b.time_ms - a.time_ms),
    volume: counted && volume > 0 ? volume : null,
    up: change >= 0,
  };
}

/**
 * Writes a time span as the measure shows it: `3d`, `3d 4h`, `5h`,
 * `5h 30m` or `45m`; spans under a minute show seconds.
 * @param spanMs Span in milliseconds.
 * @return Text.
 */
export function formatSpan(spanMs: number): string {
  const days = Math.floor(spanMs / 86_400_000);
  const hours = Math.floor(spanMs / 3_600_000) % 24;
  const minutes = Math.floor(spanMs / 60_000) % 60;
  if (days > 0) return hours === 0 ? `${days}d` : `${days}d ${hours}h`;
  if (hours > 0) return minutes === 0 ? `${hours}h` : `${hours}h ${minutes}m`;
  if (minutes > 0) return `${minutes}m`;
  return `${Math.floor(spanMs / 1000)}s`;
}

/**
 * Writes a volume compactly (`950`, `12.3K`, `4.5M`, `1.2B`).
 * @param volume Volume.
 * @return Text.
 */
function compact(volume: number): string {
  for (const [size, unit] of [
    [1e9, 'B'],
    [1e6, 'M'],
    [1e3, 'K'],
  ] as const) {
    if (volume >= size) return `${(volume / size).toFixed(1)}${unit}`;
  }
  // Whole volumes keep their zeros (410, not 41); fractions lose trailing ones.
  return volume >= 100
    ? volume.toFixed(0)
    : volume.toFixed(2).replace(/\.?0+$/, '');
}

/**
 * Returns the decimals a tick size shows.
 * @param tickSize Tick size as a decimal string, or null.
 * @return Fraction digits; 2 without a tick size.
 */
function decimalsOf(tickSize: string | null): number {
  if (tickSize === null) return 2;
  try {
    const text = Decimal.parse(tickSize).toString();
    const dot = text.indexOf('.');
    return dot < 0 ? 0 : text.length - dot - 1;
  } catch {
    return 2;
  }
}

/**
 * Writes the measure's label: the change with its percent and ticks, then
 * the bars and time, then the volume when known. A minus sign (U+2212)
 * marks a fall.
 * @param stats Measures.
 * @param tickSize Tick size (sets the price decimals), or null.
 * @return Label lines.
 */
export function measureLines(
  stats: MeasureStats,
  tickSize: string | null
): string[] {
  const sign = stats.change < 0 ? '−' : '';
  const percent = `${stats.change < 0 ? '−' : '+'}${Math.abs(stats.percent).toFixed(2)}%`;
  const change = Math.abs(stats.change).toFixed(decimalsOf(tickSize));
  const ticks = stats.ticks === null ? '' : ` ${sign}${Math.abs(stats.ticks)}`;
  const lines = [
    `${sign}${change} (${percent})${ticks}`,
    `${stats.bars} bars, ${formatSpan(stats.spanMs)}`,
  ];
  if (stats.volume !== null) lines.push(`Vol ${compact(stats.volume)}`);
  return lines;
}

/**
 * Paints a measure: a translucent box between the points with arrows
 * along its middle and a label above a rise or below a fall, kept inside
 * the plot.
 * @param ctx 2D context in CSS-pixel space.
 * @param transform Transforms of the frame.
 * @param a First point.
 * @param b Second point.
 * @param lines Label lines (`measureLines`).
 * @param up Whether the measure rises.
 * @param fontFamily CSS font family.
 */
export function paintMeasure(
  ctx: CanvasRenderingContext2D,
  transform: PixelTransform,
  a: DrawingAnchor,
  b: DrawingAnchor,
  lines: readonly string[],
  up: boolean,
  fontFamily: string
): void {
  const ax = transform.timeToX(a.time_ms);
  const bx = transform.timeToX(b.time_ms);
  const ay = transform.priceToY(Number(a.price));
  const by = transform.priceToY(Number(b.price));
  if (ax === null || bx === null || ay === null || by === null) return;
  const color = up ? MEASURE_UP_COLOR : MEASURE_DOWN_COLOR;
  const left = Math.min(ax, bx);
  const top = Math.min(ay, by);
  const width = Math.abs(bx - ax);
  const height = Math.abs(by - ay);
  ctx.save();
  ctx.fillStyle = `${color}33`;
  ctx.fillRect(left, top, width, height);
  ctx.strokeStyle = color;
  ctx.lineWidth = 1;
  const arrow = (x0: number, y0: number, x1: number, y1: number) => {
    const length = Math.hypot(x1 - x0, y1 - y0);
    if (length < 8) return;
    const ux = (x1 - x0) / length;
    const uy = (y1 - y0) / length;
    ctx.beginPath();
    ctx.moveTo(x0, y0);
    ctx.lineTo(x1, y1);
    ctx.moveTo(x1, y1);
    ctx.lineTo(x1 - ux * 6 - uy * 4, y1 - uy * 6 + ux * 4);
    ctx.moveTo(x1, y1);
    ctx.lineTo(x1 - ux * 6 + uy * 4, y1 - uy * 6 - ux * 4);
    ctx.stroke();
  };
  const cx = left + width / 2;
  const cy = top + height / 2;
  arrow(cx, ay, cx, by);
  arrow(ax, cy, bx, cy);
  ctx.font = `500 12px ${fontFamily}`;
  const lineHeight = 16;
  const textWidth = Math.max(...lines.map(line => ctx.measureText(line).width));
  const boxWidth = textWidth + 20;
  const boxHeight = lines.length * lineHeight + 10;
  // The layer's canvas is in device pixels; without one (test doubles)
  // the label is only kept off the top and left edges.
  const ratio = globalThis.devicePixelRatio || 1;
  const plotWidth = (ctx.canvas?.width ?? Infinity) / ratio;
  const plotHeight = (ctx.canvas?.height ?? Infinity) / ratio;
  let boxTop = up ? top - 8 - boxHeight : top + height + 8;
  if (boxTop < 4) boxTop = top + height + 8;
  if (boxTop + boxHeight > plotHeight - 4) {
    boxTop = Math.max(4, top - 8 - boxHeight);
  }
  const boxLeft = Math.max(
    4,
    Math.min(cx - boxWidth / 2, plotWidth - boxWidth - 4)
  );
  ctx.fillStyle = color;
  ctx.beginPath();
  if (typeof ctx.roundRect === 'function') {
    ctx.roundRect(boxLeft, boxTop, boxWidth, boxHeight, 4);
  } else {
    ctx.rect(boxLeft, boxTop, boxWidth, boxHeight);
  }
  ctx.fill();
  ctx.fillStyle = '#ffffff';
  ctx.textAlign = 'center';
  ctx.textBaseline = 'top';
  lines.forEach(
    (line, i) =>
      void ctx.fillText(
        line,
        boxLeft + boxWidth / 2,
        boxTop + 5 + i * lineHeight
      )
  );
  ctx.restore();
}
