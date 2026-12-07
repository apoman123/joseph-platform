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

import type {ScriptResult, ScriptVisual} from '@joseph/contracts';
import type {StudyState} from '@joseph/terminal-shell';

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
      ...(override.plot_type !== undefined ? {style: override.plot_type} : {}),
      ...(override.line_style !== undefined
        ? {line_style: override.line_style}
        : {}),
      ...(override.visible === false ? {hidden: true} : {}),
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
  return {
    ...result,
    plot_styles: plotStyles,
    visuals: (result.visuals ?? []).flatMap(visual => {
      const styled = restyle(visual);
      return styled ? [styled] : [];
    }),
  };
}

/**
 * Formats a study value for the legend, the scale labels and the data
 * window.
 * @param value Value, or null.
 * @param precision Decimals chosen in the style, or null for the default
 *     (integers plain, two decimals from 1000, otherwise four).
 * @return Grouped digits, or `—` without a value.
 */
export function formatStudyValue(
  value: number | null | undefined,
  precision: number | null
): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return '—';
  }
  const digits =
    precision ??
    (Number.isInteger(value) ? 0 : Math.abs(value) >= 1000 ? 2 : 4);
  return value.toLocaleString('en-US', {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  });
}

/**
 * Lists the plot values a study shows in its legend row.
 * @param result Study result (as of the replay cursor), or undefined.
 * @param study The study.
 * @param barMs Bar under the crosshair, or null for the latest bar.
 * @return One value per drawn plot that is not hidden; empty when values
 *     are switched off.
 */
export function statusValues(
  result: ScriptResult | undefined,
  study: Pick<StudyState, 'colors' | 'style'>,
  barMs: number | null
): StatusValue[] {
  if (!result || !study.style.status_values) return [];
  const styled = styledResult(result, study);
  return styled.plots.flatMap(plot => {
    const style = styled.plot_styles?.[plot.name] ?? {};
    if (style.display === 'data_window' || style.hidden === true) return [];
    const point =
      barMs === null
        ? plot.points.at(-1)
        : plot.points.find(item => item.time_ms === barMs);
    const color = typeof style.color === 'string' ? style.color : '#5cb8e6';
    return [
      {
        name: plot.name,
        text: formatStudyValue(point?.value, study.style.precision),
        color: color.slice(0, 7),
      },
    ];
  });
}
