/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Canvas layers of script results (Pine and Python) and the
 * fill arrows of strategy backtests.
 *
 * One study paints in TradingView's order: `barcolor`, fills, levels, plots
 * in declaration order, candles and shapes, then its drawings (linefills,
 * boxes, polylines, lines, labels, tables). `bgcolor` bands go to a layer
 * behind the price series. A study in its own pane can still put outputs
 * with `force_overlay` on the price pane: `part` selects which outputs a
 * layer paints.
 */

import {
  scriptColor,
  type CanvasLayer,
  type CoordinateTransform,
} from '@joseph/chart-core';
import type {
  PlotStyleSpec,
  ScriptResult,
  ScriptVisual,
} from '@joseph/contracts';
import {barGrid} from './script-bars';
import {drawsPlot, paintPlot} from './script-plots';
import {paintVisual, type ScriptHit, type VisualFrame} from './script-visuals';
import {formatPlotValue} from './study-look';

export {TABLE_MAX_COLUMNS, TABLE_MAX_ROWS, tableCells} from './script-visuals';
export type {ScriptHit} from './script-visuals';

/**
 * Accepts only literal hex colors; user output cannot inject CSS or URLs.
 * @param value Untrusted declared color.
 * @param fallback Safe fallback hex color.
 * @return Valid hex color or fallback.
 */
export function pythonColor(value: unknown, fallback = '#5cb8e6'): string {
  return typeof value === 'string' &&
    /^#(?:[0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(value)
    ? value
    : fallback;
}

/** Value labels of a study at the right edge of its pane. */
export interface ScaleLabels {
  /** Whether each drawn plot's last value is labelled. */
  show: boolean;
  /** Decimals of the labels; null for the default. */
  precision: number | null;
}

/**
 * Which outputs a layer paints: all of them (a study on the price pane),
 * those of the study's own pane, or those a pane study forces onto the
 * price pane.
 */
export type ScriptPart = 'all' | 'pane' | 'forced';

/** Options of a script layer. */
export interface ScriptCanvasOptions {
  /** Which outputs to paint (default `all`). */
  part?: ScriptPart;
  /**
   * Paints only the `bgcolor` bands (a layer behind the price series)
   * when true, everything but them when false, and everything when left
   * out.
   */
  background?: boolean;
  /** Receives the tooltip areas of each frame. */
  onHits?: (hits: readonly ScriptHit[]) => void;
}

/** Drawing kinds in paint order, after the plots. */
const DRAWING_ORDER: readonly string[] = [
  'linefill',
  'box',
  'polyline',
  'line',
  'label',
  'table',
];

/** Most drawings of one kind a layer paints. */
const MAX_DRAWINGS_PER_KIND = 500;

/**
 * Returns whether an output belongs to a layer's part.
 * @param forced Whether the output is forced onto the price pane.
 * @param part Layer part.
 * @return True when the layer paints it.
 */
function inPart(forced: boolean, part: ScriptPart): boolean {
  return part === 'all' || (part === 'forced') === forced;
}

/**
 * Returns whether a result has outputs a pane study forces onto the price
 * pane.
 * @param result Script result.
 * @return True when a plot or visual sets `force_overlay`.
 */
export function hasForcedOutputs(result: ScriptResult): boolean {
  return (
    Object.values(result.plot_styles ?? {}).some(
      style => style?.force_overlay === true
    ) ||
    [...(result.visuals ?? []), ...(result.bar_visuals ?? [])].some(
      visual => visual.data.force_overlay === true
    )
  );
}

/**
 * Returns whether a result has `bgcolor` bands.
 * @param result Script result.
 * @return True when a background layer is needed.
 */
export function hasBackground(result: ScriptResult): boolean {
  return [...(result.visuals ?? []), ...(result.bar_visuals ?? [])].some(
    visual => visual.kind === 'bgcolor'
  );
}

/**
 * Paints one value label at the right edge of the pane, next to the price
 * scale, in the plot's color.
 * @param ctx Canvas context clipped to the pane.
 * @param transform Pane transforms.
 * @param tag Value, text and plot color.
 */
function paintScaleLabel(
  ctx: CanvasRenderingContext2D,
  transform: CoordinateTransform,
  tag: {value: number; text: string; color: string}
): void {
  const yy = transform.priceToY(tag.value);
  if (yy === null || yy < 0 || yy > transform.height) return;
  ctx.save();
  ctx.setLineDash([]);
  ctx.globalAlpha = 1;
  ctx.font = '11px monospace';
  const width = ctx.measureText(tag.text).width + 8;
  ctx.fillStyle = tag.color.slice(0, 7);
  ctx.fillRect(transform.width - width, yy - 8, width, 16);
  ctx.fillStyle = '#0b1820';
  ctx.fillText(tag.text, transform.width - width + 4, yy + 4);
  ctx.restore();
}

/**
 * Paints the fill arrows of a strategy backtest.
 * @param ctx Canvas context.
 * @param transform Frame transforms.
 * @param result Backtest result.
 */
function paintFillArrows(
  ctx: CanvasRenderingContext2D,
  transform: CoordinateTransform,
  result: ScriptResult
): void {
  ctx.font = '11px monospace';
  for (const fill of result.fills) {
    const xx = transform.timeToX(fill.time_ms);
    const yy = transform.priceToY(fill.price);
    if (xx === null || yy === null) continue;
    const sign = fill.side === 'buy' ? 1 : -1;
    ctx.strokeStyle = fill.side === 'buy' ? '#3cc79a' : '#f0645a';
    ctx.fillStyle = ctx.strokeStyle;
    ctx.lineWidth = 2;
    ctx.setLineDash([]);
    ctx.beginPath();
    ctx.moveTo(xx, yy + sign * 25);
    ctx.lineTo(xx, yy);
    ctx.moveTo(xx - 5, yy + sign * 7);
    ctx.lineTo(xx, yy);
    ctx.lineTo(xx + 5, yy + sign * 7);
    ctx.stroke();
    ctx.fillText(
      fill.effect === 'reversal'
        ? 'Exit / Entry'
        : fill.effect === 'exit'
          ? 'Exit'
          : 'Entry',
      xx + 7,
      yy + sign * 22
    );
  }
}

/**
 * Builds a canvas layer of a script result.
 * @param id Chart-local unique layer identity.
 * @param result Validated backend result for the selected source/version.
 * @param colors Per-series user color overrides.
 * @param skip Plot drawn natively by the host pane (not painted again).
 * @param labels Value labels at the right edge: whether to draw them and
 *     the decimals of their values.
 * @param options Which outputs the layer paints and a tooltip receiver.
 * @return Renderer using only finite coordinates, literal colors and plain
 *     text; plots listed only in the data window or hidden by the study's
 *     style are not painted.
 */
export function pythonCanvas(
  id: string,
  result: ScriptResult,
  colors: Readonly<Record<string, string>> = {},
  skip: string | null = null,
  labels: ScaleLabels = {show: false, precision: null},
  options: ScriptCanvasOptions = {}
): CanvasLayer {
  const part = options.part ?? 'all';
  const background = options.background === true;
  const split = options.background !== undefined;
  const visuals = [...(result.visuals ?? []), ...(result.bar_visuals ?? [])]
    .filter(visual => inPart(visual.data.force_overlay === true, part))
    .filter(visual => !split || (visual.kind === 'bgcolor') === background);
  const byKind = new Map<string, ScriptVisual[]>();
  for (const visual of visuals) {
    const list = byKind.get(visual.kind) ?? [];
    list.push(visual);
    byKind.set(visual.kind, list);
  }
  const kinds = (...names: string[]) =>
    names.flatMap(name =>
      (byKind.get(name) ?? []).slice(-MAX_DRAWINGS_PER_KIND)
    );
  const plots = background
    ? []
    : result.plots.filter(plot => {
        const style: PlotStyleSpec = result.plot_styles?.[plot.name] ?? {};
        return inPart(style.force_overlay === true, part);
      });
  return {
    id,
    zIndex: 20,
    ...(background ? {behind: true} : {}),
    draw(ctx, transform) {
      ctx.save();
      ctx.beginPath();
      ctx.rect(0, 0, transform.width, transform.height);
      ctx.clip();
      ctx.font = '11px monospace';
      const frame: VisualFrame = {
        ctx,
        transform,
        grid: barGrid(result, transform),
        result,
        hits: [],
        ownPane: part === 'pane',
      };
      const paint = (list: readonly ScriptVisual[]) => {
        for (const visual of list) {
          paintVisual(frame, visual);
        }
      };
      paint(kinds('bgcolor', 'barcolor', 'fill', 'hline'));
      const tags: Array<{value: number; text: string; color: string}> = [];
      for (const plot of plots) {
        const style: PlotStyleSpec = result.plot_styles?.[plot.name] ?? {};
        if (!drawsPlot(style)) continue;
        const override = colors[plot.name];
        const flags = style.display_flags;
        if (
          labels.show &&
          (!Array.isArray(flags) || flags.includes('price_scale'))
        ) {
          const last = plot.points.findLast(point => point.value !== null);
          if (last && last.value !== null) {
            tags.push({
              value: last.value,
              text: formatPlotValue(last.value, style, labels.precision),
              color:
                scriptColor(override) ??
                scriptColor(last.color) ??
                pythonColor(style.color),
            });
          }
        }
        if (plot.name === skip) continue;
        ctx.save();
        paintPlot(ctx, transform, frame.grid, plot, style, override);
        ctx.restore();
      }
      paint(kinds('candle', 'bar', 'shape'));
      paint(kinds(...DRAWING_ORDER));
      for (const tag of tags) {
        paintScaleLabel(ctx, transform, tag);
      }
      if (result.overlay && part !== 'pane' && !background) {
        paintFillArrows(ctx, transform, result);
      }
      ctx.restore();
      options.onHits?.(frame.hits);
    },
  };
}
