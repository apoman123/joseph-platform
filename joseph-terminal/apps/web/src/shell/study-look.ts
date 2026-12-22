/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Applies a study's saved style (`StudyState.colors` and
 * `StudyState.style`) to its run result before it is painted, and formats
 * its values for the legend's status line. Styles are keyed by the names
 * the script publishes (plot names, level names, fill ids), so they work
 * for every built-in, plugin and owned script. Nothing here re-runs a
 * study: a style change repaints the last result.
 */

import type {
  PlotPoint,
  PlotSeries,
  PlotStyleSpec,
  ScriptResult,
  ScriptVisual,
} from '@joseph/contracts';
import type {StudyState} from '@joseph/terminal-shell';
import {getActiveIntlTag} from '@joseph/i18n';
import {formatCompact} from './format';

/** Plot types the painter draws (`StudyPlotStyle.plot_type`). */
export const PLOT_TYPES = [
  'line',
  'step',
  'area',
  'histogram',
  'columns',
  'circles',
  'crosses',
] as const;

/** Dialog labels of the plot types. */
export const PLOT_TYPE_LABELS: Readonly<Record<string, string>> = {
  line: 'Line',
  step: 'Step line',
  area: 'Area',
  histogram: 'Histogram',
  columns: 'Columns',
  circles: 'Circles',
  crosses: 'Cross',
};

/** Line styles of plots and levels. */
export const LINE_STYLES = ['solid', 'dashed', 'dotted'] as const;

/** One value of the status line. */
export interface StatusValue {
  /** Plot name. */
  name: string;
  /** Formatted value, `—` when the bar has none. */
  text: string;
  /** Plot color. */
  color: string;
}

/**
 * Applies the plot, level and fill overrides of a study to a result.
 * Hidden plots and levels stay in the result (the data window and fills
 * still read them) but are marked `hidden`; hidden fills are removed.
 * @param result Run result.
 * @param study The study whose style applies.
 * @return A styled copy; the result itself is not changed.
 */
export function styledResult(
  result: ScriptResult,
  study: Pick<StudyState, 'colors' | 'style'>
): ScriptResult {
  const style = study.style;
  const colors = study.colors as Readonly<Record<string, string | undefined>>;
  const plotStyles: NonNullable<ScriptResult['plot_styles']> = {};
  for (const plot of result.plots) {
    const base = result.plot_styles?.[plot.name] ?? {};
    const override = style.plots[plot.name] ?? {};
    const color = colors[plot.name];
    plotStyles[plot.name] = {
      ...base,
      ...(color ? {color} : {}),
      ...(override.width !== undefined ? {width: override.width} : {}),
      // A plot type chosen in the dialog replaces the script's Pine style.
      ...(override.plot_type !== undefined
        ? {style: override.plot_type, pine_style: undefined}
        : {}),
      ...(override.line_style !== undefined
        ? {line_style: override.line_style}
        : {}),
      // `user_hidden` tells a plot the user hid from one the script
      // keeps off the chart (whose values may still show).
      ...(override.visible === false ? {hidden: true, user_hidden: true} : {}),
    };
  }
  /**
   * Applies level and fill overrides to one drawing.
   * @param visual Script drawing.
   * @return The styled drawing, or null when it is hidden.
   */
  function restyle(visual: ScriptVisual): ScriptVisual | null {
    if (visual.kind === 'hline') {
      const level = style.levels[visual.id];
      if (!level) return visual;
      return {
        ...visual,
        data: {
          ...visual.data,
          ...(level.value !== undefined ? {price: level.value} : {}),
          ...(level.color !== undefined ? {color: level.color} : {}),
          ...(level.line_style !== undefined ? {style: level.line_style} : {}),
          ...(level.width !== undefined ? {width: level.width} : {}),
          ...(level.visible === false ? {hidden: true} : {}),
        },
      };
    }
    if (visual.kind === 'fill') {
      const fill = style.fills[visual.id];
      if (!fill) return visual;
      if (fill.visible === false) return null;
      return {
        ...visual,
        data: {
          ...visual.data,
          ...(fill.color !== undefined ? {color: fill.color} : {}),
          ...(fill.opacity !== undefined ? {opacity: fill.opacity} : {}),
        },
      };
    }
    return visual;
  }
  /**
   * Applies the overrides of the series a per-bar shape or candle belongs
   * to (Pine `plotshape`, `plotchar`, `plotarrow`, `plotcandle`, `plotbar`).
   * @param visual Per-bar visual.
   * @return The styled visual, or null when its series is hidden.
   */
  function restyleBar(visual: ScriptVisual): ScriptVisual | null {
    const series =
      visual.kind === 'shape'
        ? visual.data.plot
        : visual.kind === 'candle' || visual.kind === 'bar'
          ? visual.data.name
          : undefined;
    if (typeof series !== 'string') return visual;
    if (style.plots[series]?.visible === false) return null;
    const color = colors[series];
    return color
      ? {
          ...visual,
          data: {
            ...visual.data,
            color,
            ...(visual.kind === 'shape' ? {} : {wickcolor: color}),
          },
        }
      : visual;
  }
  return {
    ...result,
    plot_styles: plotStyles,
    visuals: (result.visuals ?? []).flatMap(visual => {
      const styled = restyle(visual);
      return styled ? [styled] : [];
    }),
    bar_visuals: (result.bar_visuals ?? []).flatMap(visual => {
      const styled = restyleBar(visual);
      return styled ? [styled] : [];
    }),
  };
}

/**
 * Lists the series the Style tab offers: drawn plots, and the shapes and
 * candles a Pine script draws per bar (one row per candle, under its open
 * series). Series a script lists only in the data window, keeps hidden or
 * declares `editable=false` are left out.
 * @param result Run result.
 * @return Series in declaration order.
 */
export function stylePlots(result: ScriptResult): PlotSeries[] {
  return result.plots.filter(plot => {
    const style = result.plot_styles?.[plot.name] ?? {};
    if (typeof style.pine_style !== 'string') {
      return style.display !== 'data_window';
    }
    if (style.editable === false || style.pine_style === 'hidden') {
      return false;
    }
    const pane =
      !Array.isArray(style.display_flags) ||
      style.display_flags.includes('pane');
    if (!pane) return false;
    if (style.pine_style === 'shape') return true;
    if (style.pine_style === 'candle' || style.pine_style === 'bar') {
      return style.role === 'open';
    }
    return style.display !== 'data_window' && style.hidden !== true;
  });
}

/**
 * Returns whether the Style tab offers plot types for a series (not for
 * Pine shapes and candles).
 * @param style Series style.
 * @return True for line-like series.
 */
export function hasPlotType(style: PlotStyleSpec): boolean {
  return (
    typeof style.pine_style !== 'string' ||
    !['shape', 'candle', 'bar'].includes(style.pine_style)
  );
}

/**
 * Formats a study value for the legend, the scale labels and the data
 * window.
 * @param value Value, or null.
 * @param precision Decimals chosen in the style, or null for the default
 *     (integers plain, two decimals from 1000, otherwise four).
 * @param locale BCP-47 tag for grouping and decimals; defaults to the
 *     active interface locale.
 * @return Grouped digits, or `—` without a value.
 */
export function formatStudyValue(
  value: number | null | undefined,
  precision: number | null,
  locale = getActiveIntlTag()
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return '—';
  }
  const digits =
    precision ??
    (Number.isInteger(value) ? 0 : Math.abs(value) >= 1000 ? 2 : 4);
  return value.toLocaleString(locale, {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  });
}

/**
 * Returns where a series' values show: the Pine display flags, or for a
 * Python series everywhere unless it is listed only in the data window.
 * @param style Series style.
 * @param surface `status_line` or `data_window`.
 * @return True when the series' value shows there.
 */
export function showsValue(
  style: PlotStyleSpec,
  surface: 'status_line' | 'data_window'
): boolean {
  if (Array.isArray(style.display_flags)) {
    return style.display_flags.includes(surface);
  }
  if (surface === 'data_window') return true;
  return style.display !== 'data_window' && style.hidden !== true;
}

/**
 * Finds the point a series draws on a bar: with an offset of `k` bars, the
 * bar shows the value computed `k` bars earlier.
 * @param plot Series.
 * @param style Series style.
 * @param barMs Bar start, or null for the latest bar.
 * @return The point, or undefined when the bar shows none.
 */
export function pointOnBar(
  plot: PlotSeries,
  style: PlotStyleSpec,
  barMs: number | null
): PlotPoint | undefined {
  const offset =
    typeof style.offset === 'number' && Number.isFinite(style.offset)
      ? Math.round(style.offset)
      : 0;
  const shown =
    barMs === null
      ? plot.points.length - 1
      : plot.points.findIndex(item => item.time_ms === barMs);
  if (shown < 0) return undefined;
  return plot.points[shown - offset];
}

/**
 * Formats a series value as the script declares it: `format.percent`
 * adds `%`, `format.volume` abbreviates (K, M, B) and `precision` sets the
 * decimals; the study's precision setting wins.
 * @param value Value, or null.
 * @param style Series style.
 * @param precision Decimals chosen in the study's style, or null.
 * @return Formatted value, `—` without a value.
 */
export function formatPlotValue(
  value: number | null | undefined,
  style: PlotStyleSpec,
  precision: number | null
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return '—';
  }
  const declared =
    typeof style.precision === 'number' && Number.isInteger(style.precision)
      ? Math.min(16, Math.max(0, style.precision))
      : null;
  if (style.format === 'volume' && precision === null) {
    return formatCompact(value);
  }
  if (style.format === 'percent') {
    return `${formatStudyValue(value, precision ?? declared ?? 2)}%`;
  }
  return formatStudyValue(value, precision ?? declared);
}

/**
 * Lists the plot values a study shows in its legend row.
 * @param result Study result (as of the replay cursor), or undefined.
 * @param study The study.
 * @param barMs Bar under the crosshair, or null for the latest bar.
 * @return One value per series whose value shows on the status line and
 *     that is not hidden, in the series' color on that bar; empty when
 *     values are switched off.
 */
export function statusValues(
  result: ScriptResult | undefined,
  study: Pick<StudyState, 'colors' | 'style'>,
  barMs: number | null
): StatusValue[] {
  if (!result || !study.style.status_values) return [];
  const styled = styledResult(result, study);
  const colors = study.colors as Readonly<Record<string, string | undefined>>;
  return styled.plots.flatMap(plot => {
    const style = styled.plot_styles?.[plot.name] ?? {};
    if (style.user_hidden === true || !showsValue(style, 'status_line')) {
      return [];
    }
    const point = pointOnBar(plot, style, barMs);
    const base = typeof style.color === 'string' ? style.color : '#5cb8e6';
    const color =
      colors[plot.name] ??
      (typeof point?.color === 'string' ? point.color : base);
    return [
      {
        name: plot.name,
        text: formatPlotValue(point?.value, style, study.style.precision),
        color: color.slice(0, 7),
      },
    ];
  });
}
