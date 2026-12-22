/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Anchored VWAP: the market engine's volume-weighted average
 * price from one anchor bar forward, with optional standard-deviation
 * bands. The browser computes nothing; it runs the built-in script and
 * draws its values.
 *
 * - Anchors: one. Its time picks the anchor bar (the bar nearest to it on
 *   the chart timeframe); its price only places the handle until values
 *   arrive.
 * - Values: the built-in `builtin:anchored_vwap` script run from the anchor
 *   bar with inputs `{anchor: 'time', anchor_ms: <anchor bar start>,
 *   source: 'hlc3', band_1, band_2, band_3}` (`0` turns a band off). Each
 *   bar carries its `VWAP` and `Upper k`/`Lower k` plot values. The host
 *   re-runs it when the anchor or an input changes and when a bar closes.
 * - Geometry: a polyline through `(bar_start_ms, vwap)` of every bar from
 *   the anchor bar on; for each enabled band, polylines through `upper_k`
 *   and `lower_k`; optional fill between the band 1 lines.
 * - Status: while loading or after a failed request a notice replaces the
 *   lines. A run reads up to 5 000 bars from the anchor; when the engine
 *   refuses a run the notice shows the engine's own message. A dashed
 *   vertical marker shows the anchor bar in every non-drawn state so it can
 *   be dragged.
 * - Hit-testing: the handle first, then the VWAP and band polylines (or
 *   the vertical marker when nothing is drawn).
 * - Handles: one, at the VWAP of the anchor bar when known, otherwise at
 *   the anchor itself. Dragging it moves the anchor and re-requests.
 * - Style: color, width and dash of the VWAP line (bands use the same
 *   color, 1 px, dashed); `fill_color` fills band 1 (off by default);
 *   `show_labels` tags the latest value. Inputs: band 1-3 multipliers.
 */

import {
  CONTINUOUS_CALENDAR,
  type BarCalendar,
  type DrawingDocument,
  type Timeframe,
} from '@joseph/contracts';
import {
  anchorPoints,
  applyStroke,
  barStartAt,
  decimalValue,
  distanceToPolyline,
  drawHandles,
  drawLabel,
  drawNotice,
  formatPrice,
  hitHandles,
  inputDefaults,
  LABEL_CHAR_WIDTH_PX,
  noticeBounds,
  pointInRect,
  readInput,
  seriesPointAt,
  seriesStatusMessage,
  strokePath,
  type DrawingSeriesRequest,
  type DrawingSeriesState,
  type PixelTransform,
  type Point,
  type ToolChoiceInput,
  type ToolPlugin,
} from '@joseph/drawing-core';
import {translate} from '@joseph/i18n';

/** Built-in script the tool runs. */
export const ANCHORED_VWAP_SCRIPT = 'builtin:anchored_vwap';

/** Price source sent to the engine: typical price (high + low + close) / 3. */
export const ANCHORED_VWAP_SOURCE = 'hlc3';

/** Band multiplier choices in standard deviations (`'0'` = off). */
const BAND_CHOICES: ToolChoiceInput['choices'] = [
  {
    value: '0',
    get label() {
      return translate('Off', 'packages');
    },
  },
  {value: '0.5', label: '0.5σ'},
  {value: '1', label: '1σ'},
  {value: '1.5', label: '1.5σ'},
  {value: '2', label: '2σ'},
  {value: '2.5', label: '2.5σ'},
  {value: '3', label: '3σ'},
];

/**
 * Band inputs (props `band_1` .. `band_3`), in standard deviations.
 * Band 1 defaults to 1σ, bands 2 and 3 to off.
 */
export const ANCHORED_VWAP_INPUTS: readonly ToolChoiceInput[] = [1, 2, 3].map(
  (k): ToolChoiceInput => ({
    key: `band_${k}`,
    label: `Band ${k}`,
    kind: 'choice',
    defaultValue: k === 1 ? '1' : '0',
    choices: BAND_CHOICES,
  })
);

/** One plotted value. */
export interface PlotPoint {
  /** Bar start, epoch milliseconds (UTC). */
  timeMs: number;
  /** Value in price units, as a float for plotting only. */
  value: number;
}

/** One enabled band. */
export interface VwapBand {
  /** Band number (1-3). */
  k: number;
  /** Standard-deviation multiplier (decimal string). */
  multiplier: string;
  /** Upper band line (script `Upper <k>` values). */
  upper: PlotPoint[];
  /** Lower band line (script `Lower <k>` values). */
  lower: PlotPoint[];
}

/** What the tool shows for a series state. */
export type VwapView =
  | {
      /** Lines are drawn. */
      kind: 'ready';
      /** Anchor bar start, epoch milliseconds. */
      anchorBarMs: number;
      /** VWAP line. */
      line: PlotPoint[];
      /** Enabled bands. */
      bands: VwapBand[];
      /** Latest VWAP (decimal string). */
      latest: string;
    }
  | {
      /** A notice replaces the lines. */
      kind: 'notice';
      /** Anchor bar start (epoch milliseconds), or null before any request. */
      anchorBarMs: number | null;
      /** Notice text. */
      text: string;
    };

/**
 * Builds the engine request for a drawing.
 * @param doc Drawing; only its first anchor's time and the band props are
 *     read.
 * @param timeframe Chart timeframe; the anchor time is rounded to the nearest
 *     bar start on it.
 * @param calendar Session calendar of the instrument (default UTC bars).
 * @return Request from the anchor bar on, or null without an anchor.
 */
export function anchoredVwapRequest(
  doc: Pick<DrawingDocument, 'anchors' | 'props'>,
  timeframe: Timeframe,
  calendar?: BarCalendar
): DrawingSeriesRequest | null {
  const anchor = doc.anchors[0];
  if (!anchor) return null;
  const anchorMs = barStartAt(anchor.time_ms, timeframe, calendar);
  const bands = Object.fromEntries(
    ANCHORED_VWAP_INPUTS.map(input => [
      input.key,
      Number(readInput(doc, input)) || 0,
    ])
  );
  return {
    scriptId: ANCHORED_VWAP_SCRIPT,
    fromMs: anchorMs,
    inputs: {
      anchor: 'time',
      anchor_ms: anchorMs,
      source: ANCHORED_VWAP_SOURCE,
      ...bands,
    },
  };
}

/**
 * Collects one engine value as plot points.
 * @param points Series points, sorted by bar start.
 * @param key Value key, e.g. `vwap` or `upper_1`.
 * @return Plot points; bars whose value is null or malformed are skipped.
 */
function lineOf(
  points: DrawingSeriesState['points'],
  key: string
): PlotPoint[] {
  const line: PlotPoint[] = [];
  for (const point of points) {
    const value = decimalValue(point, key);
    if (value !== null) {
      line.push({timeMs: point.bar_start_ms, value: Number(value)});
    }
  }
  return line;
}

/**
 * Interprets a series state as lines to draw or a notice.
 * @param series Series state (null before any request).
 * @return View: the VWAP line and enabled bands from the anchor bar on, or a
 *     notice (loading, error, refusal or no values yet).
 */
export function vwapView(series: DrawingSeriesState | null): VwapView {
  const message = seriesStatusMessage(series);
  if (!series || message) {
    return {
      kind: 'notice',
      anchorBarMs: series?.request.fromMs ?? null,
      text: message ?? '',
    };
  }
  const anchorBarMs = series.request.fromMs;
  const points = series.points.filter(p => p.bar_start_ms >= anchorBarMs);
  const line = lineOf(points, 'VWAP');
  const lastPoint = [...points]
    .reverse()
    .find(p => decimalValue(p, 'VWAP') !== null);
  const latest = decimalValue(lastPoint, 'VWAP');
  if (line.length === 0 || latest === null) {
    // With no points and a response no newer than the anchor bar's close,
    // the engine has had no closed bar to compute from yet.
    const pending =
      points.length === 0 &&
      (series.asOfMs === null ||
        series.asOfMs <=
          (series.calendar ?? CONTINUOUS_CALENDAR).endOf(
            series.timeframe,
            anchorBarMs
          ));
    return {
      kind: 'notice',
      anchorBarMs,
      text: pending
        ? translate('Waiting for the anchor bar to close', 'packages')
        : translate('No engine values for this anchor yet', 'packages'),
    };
  }
  // Bands follow the request this series answered, not the current props,
  // so new multipliers are never paired with values computed for old ones.
  const bands: VwapBand[] = [];
  for (let k = 1; k <= 3; k += 1) {
    const raw = series.request.inputs[`band_${k}`];
    if (typeof raw !== 'number' || !(raw > 0)) continue;
    bands.push({
      k,
      multiplier: String(raw),
      upper: lineOf(points, `Upper ${k}`),
      lower: lineOf(points, `Lower ${k}`),
    });
  }
  return {kind: 'ready', anchorBarMs, line, bands, latest};
}

/**
 * Projects plot points to CSS pixels, skipping points off either scale.
 * @param transform Current chart transform.
 * @param line Plot points.
 * @return Pixel points.
 */
function pixels(
  transform: PixelTransform,
  line: readonly PlotPoint[]
): Point[] {
  const out: Point[] = [];
  for (const {timeMs, value} of line) {
    const x = transform.timeToX(timeMs);
    const y = transform.priceToY(value);
    if (x !== null && y !== null) out.push({x, y});
  }
  return out;
}

/**
 * Returns the handle position: the VWAP at the anchor bar, else the anchor.
 * @param doc Drawing.
 * @param transform Current chart transform.
 * @param view View of the series.
 * @return Handle in CSS pixels, or null when neither can be placed.
 */
function handleOf(
  doc: DrawingDocument,
  transform: PixelTransform,
  view: VwapView
): Point | null {
  const first = view.kind === 'ready' ? view.line[0] : undefined;
  if (first) {
    const [point] = pixels(transform, [first]);
    if (point) return point;
  }
  return anchorPoints(transform, doc)?.[0] ?? null;
}

/**
 * Returns the x of the dashed anchor-bar marker.
 * @param doc Drawing.
 * @param transform Current chart transform.
 * @param view View of the series; its anchor bar wins over the raw anchor
 *     time.
 * @return X in CSS pixels, or null without an anchor or off the time scale.
 */
function markerX(
  doc: DrawingDocument,
  transform: PixelTransform,
  view: VwapView
): number | null {
  const time = view.anchorBarMs ?? doc.anchors[0]?.time_ms;
  return time === undefined ? null : transform.timeToX(time);
}

/**
 * Returns the notice's vertical centre, level with the handle.
 * It is kept 16 px inside the plot.
 * @param transform Current chart transform (plot height).
 * @param handle Handle position in CSS pixels.
 * @return Y in CSS pixels.
 */
function noticeY(transform: PixelTransform, handle: Point): number {
  return Math.max(16, Math.min(transform.height - 16, handle.y));
}

/** Anchored VWAP tool (engine-backed). */
export const anchoredVwapTool: ToolPlugin = {
  manifest: {
    id: 'anchored-vwap',
    version: 1,
    get displayName() {
      return translate('Anchored VWAP', 'packages');
    },
    group: 'studies',
    icon: 'anchor',
    anchorCount: 1,
  },
  defaultStyle: palette => ({
    color: palette.user,
    line_width: 2,
    line_style: 'solid',
    fill_color: null,
    show_labels: true,
  }),
  defaultProps: () => inputDefaults(ANCHORED_VWAP_INPUTS),
  inputs: ANCHORED_VWAP_INPUTS,
  seriesRequest: (doc, env) =>
    anchoredVwapRequest(doc, env.timeframe, env.calendar),
  render(ctx, doc, transform, state) {
    const view = vwapView(state.series ?? null);
    const handle = handleOf(doc, transform, view);
    if (!handle) return;
    if (view.kind === 'notice') {
      const x = markerX(doc, transform, view) ?? handle.x;
      applyStroke(ctx, doc.style, state);
      ctx.lineWidth = 1;
      ctx.setLineDash([3, 4]);
      strokePath(ctx, [
        {x, y: 0},
        {x, y: transform.height},
      ]);
      if (view.text) {
        drawNotice(
          ctx,
          view.text,
          x + 8,
          noticeY(transform, handle),
          state,
          transform.width
        );
      }
      drawHandles(ctx, [handle], state);
      return;
    }
    const band1 = view.bands.find(band => band.k === 1);
    if (doc.style.fill_color && band1) {
      const upper = pixels(transform, band1.upper);
      const lower = pixels(transform, band1.lower).reverse();
      if (upper.length > 1 && lower.length > 1) {
        ctx.fillStyle = doc.style.fill_color;
        ctx.beginPath();
        [...upper, ...lower].forEach((p, i) =>
          i === 0 ? void ctx.moveTo(p.x, p.y) : void ctx.lineTo(p.x, p.y)
        );
        ctx.closePath();
        ctx.fill();
      }
    }
    for (const band of view.bands) {
      applyStroke(ctx, doc.style, state);
      ctx.lineWidth = 1;
      ctx.setLineDash([4, 3]);
      strokePath(ctx, pixels(transform, band.upper));
      strokePath(ctx, pixels(transform, band.lower));
    }
    applyStroke(ctx, doc.style, state);
    const line = pixels(transform, view.line);
    strokePath(ctx, line);
    const last = line.at(-1);
    if (last && doc.style.show_labels !== false) {
      // Keeps the label (about 90 px wide) inside the plot's right edge.
      drawLabel(
        ctx,
        `VWAP ${formatPrice(view.latest, state.tickSize)}`,
        Math.min(last.x + 6, transform.width - 90),
        last.y,
        doc.style.color,
        state
      );
    }
    drawHandles(ctx, [handle], state);
  },
  hitTest(doc, transform, point, tolerance, series) {
    const view = vwapView(series ?? null);
    const handle = handleOf(doc, transform, view);
    if (!handle) return null;
    const hit = hitHandles([handle], point, tolerance);
    if (hit) return hit;
    // Without lines, the marker and the notice plate are the body, so a
    // drawing whose anchor is scrolled off-screen can still be selected.
    if (view.kind === 'notice') {
      const x = markerX(doc, transform, view) ?? handle.x;
      const plate = noticeBounds(
        view.text.length * LABEL_CHAR_WIDTH_PX,
        x + 8,
        noticeY(transform, handle),
        transform.width
      );
      return Math.abs(point.x - x) <= tolerance ||
        (view.text !== '' && pointInRect(point, plate))
        ? {part: 'body'}
        : null;
    }
    const lines = [
      view.line,
      ...view.bands.flatMap(band => [band.upper, band.lower]),
    ];
    return lines.some(
      line => distanceToPolyline(point, pixels(transform, line)) <= tolerance
    )
      ? {part: 'body'}
      : null;
  },
  dataRows(_doc, barStartMs, {series, tickSize}) {
    const view = vwapView(series);
    if (view.kind === 'notice') {
      return series?.refusal
        ? [
            {
              label: translate('Anchored VWAP', 'packages'),
              value: translate('refused by the engine', 'packages'),
            },
          ]
        : [];
    }
    const point = seriesPointAt(series?.points ?? [], barStartMs);
    const vwap = decimalValue(point, 'VWAP');
    if (vwap === null) return [];
    const rows = [
      {
        label: translate('Anchored VWAP', 'packages'),
        value: formatPrice(vwap, tickSize),
      },
    ];
    for (const band of view.bands) {
      const upper = decimalValue(point, `Upper ${band.k}`);
      const lower = decimalValue(point, `Lower ${band.k}`);
      if (upper !== null) {
        rows.push({
          label: `VWAP +${band.multiplier}σ`,
          value: formatPrice(upper, tickSize),
        });
      }
      if (lower !== null) {
        rows.push({
          label: `VWAP −${band.multiplier}σ`,
          value: formatPrice(lower, tickSize),
        });
      }
    }
    return rows;
  },
  describe(doc, context) {
    const view = vwapView(context?.series ?? null);
    if (!context?.series) {
      return translate('Anchored VWAP (engine)', 'packages');
    }
    if (view.kind === 'notice') return view.text;
    const from = new Date(view.anchorBarMs)
      .toISOString()
      .slice(0, 16)
      .replace('T', ' ');
    const bands = view.bands.map(band => `${band.multiplier}σ`).join(', ');
    return `VWAP ${formatPrice(view.latest, context.tickSize)} from ${from} UTC${bands ? ` · bands ${bands}` : ''}`;
  },
};
