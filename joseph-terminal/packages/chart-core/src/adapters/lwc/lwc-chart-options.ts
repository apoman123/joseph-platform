/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Appearance mapping of the Lightweight Charts adapter: the
 * chart-wide options, main-series style options, price-scale modes, line
 * styles and tick-label kinds that a `ChartAppearance` produces.
 */

import {
  ColorType,
  LineStyle,
  LineType,
  PriceScaleMode,
  TickMarkType,
  type ChartOptions,
  type DeepPartial,
} from 'lightweight-charts';
import type {ChartAppearance, SeriesConfig} from '../../chart-port';
import type {OverlayLineStyle} from '../../overlay-model';
import {withAlpha} from '../../theme';
import type {TickLabelKind} from '../../time-scale';
import type {ChartType} from '@joseph/contracts';

/** Tick label kinds by the chart library's tick mark type. */
export const TICK_KINDS: Readonly<Record<TickMarkType, TickLabelKind>> = {
  [TickMarkType.Year]: 'year',
  [TickMarkType.Month]: 'month',
  [TickMarkType.DayOfMonth]: 'day',
  [TickMarkType.Time]: 'time',
  [TickMarkType.TimeWithSeconds]: 'seconds',
};

/**
 * Maps an overlay line style to the LWC line style.
 * @param style Overlay line style.
 * @return LWC line style.
 */
export function lineStyleOf(style: OverlayLineStyle): LineStyle {
  if (style === 'dashed') return LineStyle.Dashed;
  if (style === 'dotted') return LineStyle.Dotted;
  return LineStyle.Solid;
}

/** Fully transparent colour (hidden candle bodies). */
export const TRANSPARENT = 'rgba(0, 0, 0, 0)';

/**
 * Builds the chart-wide library options of an appearance: background,
 * text, grid, crosshair, borders and the right margin.
 * @param look Appearance.
 * @return Partial chart options.
 */
export function chartOptionsFor(
  look: ChartAppearance
): DeepPartial<ChartOptions> {
  const c = look.colors;
  return {
    layout: {
      background: c.backgroundBottom
        ? {
            type: ColorType.VerticalGradient,
            topColor: c.background,
            bottomColor: c.backgroundBottom,
          }
        : {type: ColorType.Solid, color: c.background},
      textColor: c.text,
      fontSize: look.textSize,
      panes: {
        separatorColor: c.border,
        separatorHoverColor: withAlpha(c.crosshair, 0.35),
      },
    },
    grid: {
      vertLines: {color: c.gridVert, visible: look.gridVert},
      horzLines: {color: c.gridHorz, visible: look.gridHorz},
    },
    crosshair: {
      vertLine: {
        color: c.crosshair,
        style: lineStyleOf(look.crosshairStyle),
        labelBackgroundColor: c.border,
      },
      horzLine: {
        color: c.crosshair,
        style: lineStyleOf(look.crosshairStyle),
        labelBackgroundColor: c.border,
      },
    },
    timeScale: {borderColor: c.border, rightOffset: look.rightOffset},
  };
}

/**
 * Builds the style options of the main series for a chart type.
 * @param chartType Chart type.
 * @param look Appearance.
 * @return Series options (colours, visibility of parts, last price).
 */
export function seriesStyleFor(
  chartType: ChartType,
  look: ChartAppearance
): Record<string, unknown> {
  const c = look.colors;
  const common = {
    priceLineVisible: look.lastPriceLine,
    lastValueVisible: look.lastPriceLabel,
  };
  const candles = {
    upColor: look.bodyVisible ? c.up : TRANSPARENT,
    downColor: look.bodyVisible ? c.down : TRANSPARENT,
    borderVisible: look.bordersVisible,
    borderUpColor: c.borderUp,
    borderDownColor: c.borderDown,
    wickVisible: look.wicksVisible,
    wickUpColor: c.wickUp,
    wickDownColor: c.wickDown,
  };
  switch (chartType) {
    case 'bars':
      return {...common, upColor: c.up, downColor: c.down};
    case 'hollow_candles':
      // The hollow variant outlines every rising bar, so borders show even
      // when the chart hides them.
      return {...common, ...candles, borderVisible: true};
    case 'line':
      return {...common, color: c.line, lineWidth: look.lineWidth};
    case 'line_markers':
      return {
        ...common,
        color: c.line,
        lineWidth: look.lineWidth,
        pointMarkersVisible: true,
        // OpenTern caps the radius at 45% of the bar width; the library
        // takes one radius, so the line-width term stands in for it.
        pointMarkersRadius: look.lineWidth + 1.5,
      };
    case 'step_line':
      return {
        ...common,
        color: c.line,
        lineWidth: look.lineWidth,
        lineType: LineType.WithSteps,
      };
    case 'area':
      return {
        ...common,
        lineColor: c.line,
        lineWidth: look.lineWidth,
        topColor: withAlpha(c.line, 0.28),
        bottomColor: withAlpha(c.line, 0.02),
      };
    case 'baseline':
      // The carrier line stays invisible: the paint pass draws the split
      // line, the fills and the level. The price line colour keeps the last
      // price line and label visible.
      return {
        ...common,
        color: TRANSPARENT,
        lineWidth: look.lineWidth,
        priceLineColor: c.line,
      };
    case 'columns':
      // Every column carries its own colour; this is the fallback.
      return {...common, color: c.up};
    case 'high_low':
      // The carrier draws nothing: bodies, borders and wicks stay hidden
      // and the paint pass draws the bars. The price line colour keeps the
      // last price line and label visible.
      return {
        ...common,
        upColor: TRANSPARENT,
        downColor: TRANSPARENT,
        borderVisible: false,
        wickVisible: false,
        priceLineColor: c.line,
      };
    default:
      return {...common, ...candles};
  }
}

/**
 * Maps the chart's price scale mode to the library's. Compared symbols
 * merged into the main scale need a relative scale, so a linear or log
 * scale then shows percent.
 * @param mode Chart price scale mode.
 * @param merged Whether compared symbols share the main scale.
 * @return Library mode.
 */
export function scaleModeFor(
  mode: SeriesConfig['priceScale'],
  merged: boolean
): PriceScaleMode {
  if (mode === 'indexed') return PriceScaleMode.IndexedTo100;
  if (mode === 'percent' || merged) return PriceScaleMode.Percentage;
  if (mode === 'log') return PriceScaleMode.Logarithmic;
  return PriceScaleMode.Normal;
}
