/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Volume profiles: the volume traded at each price over a
 * time range, computed in the browser from the bars on the chart.
 *
 * - Fixed range (`fixed-range-volume-profile`): two anchors give the
 *   range's first and last time (their prices only place the handles).
 * - Anchored (`anchored-volume-profile`): one anchor; the range runs from
 *   it to the last bar.
 * - Rows: the range's low to high split into `props.rows` rows (default
 *   24). Each bar's volume is spread evenly over the rows its low-high
 *   span touches, as up volume when it closed at or above its open, else
 *   as down volume.
 * - Drawing: a histogram at the range's left edge, up volume in
 *   `style.color` and down volume in `style.fill_color`; rows inside the
 *   value area (the 70 % of the volume around the point of control) are
 *   drawn stronger, and the point of control (the row with the most
 *   volume) is a line across the range. Bars without a volume give "No
 *   volume" and the range only.
 * - Hit-testing: handles, then the range's box between its low and high.
 */

import type {DrawingDocument} from '@joseph/contracts';
import {
  anchorPoints,
  applyStroke,
  drawHandles,
  drawNotice,
  hitHandles,
  pointInRect,
  strokePath,
  type Point,
  type RenderState,
  type SnapBar,
  type ToolPalette,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Rows of a new profile. */
export const DEFAULT_ROWS = 24;

/** Share of the volume inside the value area. */
export const VALUE_AREA = 0.7;

/** One price row of a profile. */
export interface ProfileRow {
  /** Row bottom price. */
  low: number;
  /** Row top price. */
  high: number;
  /** Volume of bars that closed at or above their open. */
  up: number;
  /** Volume of bars that closed below their open. */
  down: number;
  /** Whether the row is inside the value area. */
  inValueArea: boolean;
}

/** A computed volume profile. */
export interface VolumeProfile {
  /** Rows from the lowest price up. */
  rows: ProfileRow[];
  /** Index of the point of control. */
  poc: number;
  /** Lowest low of the range. */
  low: number;
  /** Highest high of the range. */
  high: number;
  /** Total volume. */
  total: number;
}

/**
 * Computes the volume profile of the bars in a time range.
 * @param bars Bars sorted by start time.
 * @param fromMs First bar start of the range (UTC epoch ms).
 * @param toMs Last bar start of the range (UTC epoch ms).
 * @param rowCount Number of price rows (1 to 500).
 * @return Profile, or null when no bar of the range has a volume.
 */
export function volumeProfile(
  bars: readonly SnapBar[],
  fromMs: number,
  toMs: number,
  rowCount: number
): VolumeProfile | null {
  const [start, end] = fromMs <= toMs ? [fromMs, toMs] : [toMs, fromMs];
  const inRange = bars.filter(
    bar =>
      bar.timeMs >= start &&
      bar.timeMs <= end &&
      typeof bar.volume === 'number' &&
      Number.isFinite(bar.volume) &&
      bar.volume > 0
  );
  if (inRange.length === 0) return null;
  const low = Math.min(...inRange.map(bar => bar.low));
  const high = Math.max(...inRange.map(bar => bar.high));
  const count = Math.max(1, Math.min(500, Math.round(rowCount)));
  const step = high > low ? (high - low) / count : 1;
  const rows: ProfileRow[] = Array.from({length: count}, (_, i) => ({
    low: low + i * step,
    high: low + (i + 1) * step,
    up: 0,
    down: 0,
    inValueArea: false,
  }));
  const rowOf = (price: number) =>
    Math.max(0, Math.min(count - 1, Math.floor((price - low) / step)));
  let total = 0;
  for (const bar of inRange) {
    const volume = bar.volume ?? 0;
    const first = rowOf(bar.low);
    const last = rowOf(bar.high);
    const share = volume / (last - first + 1);
    for (let i = first; i <= last; i += 1) {
      const row = rows[i];
      if (!row) continue;
      if (bar.close >= bar.open) row.up += share;
      else row.down += share;
    }
    total += volume;
  }
  const volumeOf = (i: number) => (rows[i]?.up ?? 0) + (rows[i]?.down ?? 0);
  let poc = 0;
  for (let i = 1; i < count; i += 1) {
    if (volumeOf(i) > volumeOf(poc)) poc = i;
  }
  // The value area grows from the point of control towards the heavier
  // neighbour until it holds 70 % of the volume.
  let lo = poc;
  let hi = poc;
  let area = volumeOf(poc);
  while (area < total * VALUE_AREA && (lo > 0 || hi < count - 1)) {
    const below = lo > 0 ? volumeOf(lo - 1) : -1;
    const above = hi < count - 1 ? volumeOf(hi + 1) : -1;
    if (above >= below) {
      hi += 1;
      area += above;
    } else {
      lo -= 1;
      area += below;
    }
  }
  for (let i = lo; i <= hi; i += 1) {
    const row = rows[i];
    if (row) row.inValueArea = true;
  }
  return {rows, poc, low, high, total};
}

/**
 * Reads the profile's row count.
 * @param doc Drawing.
 * @return `props.rows` when it is a whole number from 1 to 500, else 24.
 */
export function rowsOf(doc: Pick<DrawingDocument, 'props'>): number {
  const rows = (doc.props as Record<string, unknown> | undefined)?.rows;
  return typeof rows === 'number' &&
    Number.isInteger(rows) &&
    rows >= 1 &&
    rows <= 500
    ? rows
    : DEFAULT_ROWS;
}

/**
 * Price span last drawn per document, so hit-testing (which has no bars)
 * matches the box on screen. Documents are replaced on every change, so a
 * stale entry is never read.
 */
const drawnSpans = new WeakMap<DrawingDocument, {low: number; high: number}>();

/**
 * Returns a profile's time range.
 * @param doc Drawing.
 * @param bars Bars on the chart (the anchored profile ends at the last).
 * @param anchored Whether the range runs to the last bar.
 * @return First and last time (UTC epoch ms), or null without anchors.
 */
function rangeOf(
  doc: DrawingDocument,
  bars: readonly SnapBar[],
  anchored: boolean
): [number, number] | null {
  const [a, b] = doc.anchors;
  if (!a) return null;
  if (anchored) {
    const last = bars.at(-1)?.timeMs ?? a.time_ms;
    return [a.time_ms, Math.max(a.time_ms, last)];
  }
  if (!b) return null;
  return a.time_ms <= b.time_ms
    ? [a.time_ms, b.time_ms]
    : [b.time_ms, a.time_ms];
}

/**
 * Builds a volume profile plugin.
 * @param manifest Toolbar entry and stored tool id.
 * @param anchored Whether the range runs from one anchor to the last bar.
 * @return Tool plugin.
 */
function profilePlugin(
  manifest: ToolPlugin['manifest'],
  anchored: boolean
): ToolPlugin {
  return {
    manifest,
    defaultStyle: (palette: ToolPalette) => ({
      color: palette.user,
      line_width: 1,
      line_style: 'solid',
      // Down volume: the loss colour with a hex alpha byte of 0x99 (60 %).
      fill_color: `${palette.ask}99`,
    }),
    defaultProps: () => ({rows: DEFAULT_ROWS}),
    render(
      ctx: CanvasRenderingContext2D,
      doc: DrawingDocument,
      transform,
      state: RenderState
    ) {
      const handles = anchorPoints(transform, doc) ?? [];
      const bars = state.bars ?? [];
      const range = rangeOf(doc, bars, anchored);
      if (!range || handles.length === 0) return;
      const x0 = transform.timeToX(range[0]);
      const x1 = anchored
        ? Math.min(transform.width, transform.timeToX(range[1]) ?? 0)
        : transform.timeToX(range[1]);
      if (x0 === null || x1 === null) return;
      applyStroke(ctx, doc.style, state);
      const profile = volumeProfile(bars, range[0], range[1], rowsOf(doc));
      if (!profile) {
        const ys = handles.map(p => p.y);
        ctx.setLineDash([4, 4]);
        strokePath(ctx, [
          {x: x0, y: 0},
          {x: x0, y: transform.height},
        ]);
        if (!anchored) {
          strokePath(ctx, [
            {x: x1, y: 0},
            {x: x1, y: transform.height},
          ]);
        }
        drawNotice(
          ctx,
          translate('No volume', 'packages'),
          x0 + 6,
          Math.min(...ys),
          state,
          transform.width
        );
        drawHandles(ctx, handles, state);
        return;
      }
      drawnSpans.set(doc, {low: profile.low, high: profile.high});
      const top = transform.priceToY(profile.high);
      const bottom = transform.priceToY(profile.low);
      if (top === null || bottom === null) return;
      const width = Math.max(1, x1 - x0);
      // A box tinted like the up volume marks the range.
      ctx.save();
      ctx.globalAlpha = 0.06;
      ctx.fillStyle = doc.style.color.slice(0, 7);
      ctx.fillRect(x0, top, width, bottom - top);
      ctx.restore();
      const most = Math.max(
        ...profile.rows.map(row => row.up + row.down),
        Number.MIN_VALUE
      );
      const histogram = Math.max(40, Math.min(240, width * 0.3));
      const up = doc.style.color.slice(0, 7);
      const down = (doc.style.fill_color ?? `${state.palette.ask}99`).slice(
        0,
        7
      );
      ctx.save();
      for (const row of profile.rows) {
        const yTop = transform.priceToY(row.high);
        const yBottom = transform.priceToY(row.low);
        if (yTop === null || yBottom === null) continue;
        const height = Math.max(1, yBottom - yTop - 1);
        const upWidth = (row.up / most) * histogram;
        const downWidth = (row.down / most) * histogram;
        ctx.globalAlpha = row.inValueArea ? 0.7 : 0.3;
        ctx.fillStyle = up;
        ctx.fillRect(x0, yTop, upWidth, height);
        ctx.fillStyle = down;
        ctx.fillRect(x0 + upWidth, yTop, downWidth, height);
      }
      ctx.restore();
      const poc = profile.rows[profile.poc];
      const pocY = poc ? transform.priceToY((poc.low + poc.high) / 2) : null;
      if (pocY !== null) {
        ctx.save();
        ctx.setLineDash([]);
        ctx.strokeStyle = doc.style.text_color ?? state.palette.ask;
        ctx.lineWidth = Math.max(1, doc.style.line_width);
        strokePath(ctx, [
          {x: x0, y: pocY},
          {x: x0 + width, y: pocY},
        ]);
        ctx.restore();
      }
      drawHandles(ctx, handles, state);
    },
    hitTest(doc, transform, point: Point, tolerance) {
      const handles = anchorPoints(transform, doc) ?? [];
      if (handles.length === 0) return null;
      const handle = hitHandles(handles, point, tolerance);
      if (handle) return handle;
      const [a, b] = doc.anchors;
      if (!a) return null;
      const x0 = transform.timeToX(a.time_ms);
      const x1 = anchored
        ? transform.width
        : b
          ? transform.timeToX(b.time_ms)
          : null;
      if (x0 === null || x1 === null) return null;
      const span = drawnSpans.get(doc);
      const prices = span
        ? [span.low, span.high]
        : doc.anchors.map(anchor => Number(anchor.price));
      const ys = prices
        .map(price => transform.priceToY(price))
        .filter((y): y is number => y !== null);
      if (ys.length === 0) return null;
      const rect = {
        x: Math.min(x0, x1),
        y: Math.min(...ys),
        width: Math.abs(x1 - x0),
        height: Math.max(...ys) - Math.min(...ys),
      };
      return pointInRect(point, rect, tolerance) ? {part: 'body'} : null;
    },
    describe: doc =>
      anchored
        ? `Anchored volume profile from ${new Date(doc.anchors[0]?.time_ms ?? 0).toISOString()}`
        : `Fixed range volume profile, ${rowsOf(doc)} rows`,
  };
}

/** Fixed range volume profile tool. */
export const fixedRangeVolumeProfileTool: ToolPlugin = profilePlugin(
  {
    id: 'fixed-range-volume-profile',
    version: 1,
    get displayName() {
      return translate('Fixed range volume profile', 'packages');
    },
    group: 'studies',
    icon: 'align-justify',
    anchorCount: 2,
  },
  false
);

/** Anchored volume profile tool. */
export const anchoredVolumeProfileTool: ToolPlugin = profilePlugin(
  {
    id: 'anchored-volume-profile',
    version: 1,
    get displayName() {
      return translate('Anchored volume profile', 'packages');
    },
    group: 'studies',
    icon: 'align-justify',
    anchorCount: 1,
  },
  true
);
