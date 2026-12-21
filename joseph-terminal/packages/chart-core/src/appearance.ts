/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Default chart appearance of a theme, the time zone of the
 * time-axis labels, and bar colours against the previous close.
 */

import {
  TIMEFRAME_MS,
  type BarCalendar,
  type Timeframe,
} from '@joseph/contracts';
import type {ChartAppearance, ChartBar, ChartTheme} from './chart-port';

/**
 * The baseline level as a share of the pane's height from the bottom,
 * OpenTern's default; the chart's `baseline.level_percent` setting
 * overrides it.
 */
export const BASELINE_LEVEL_PERCENT = 50;

/**
 * Returns the appearance a chart has before any settings: theme colours,
 * candles with wicks and no borders, a dashed crosshair, grid lines, 11 px
 * text, auto scale on the right with every price label.
 * @param theme Theme colours.
 * @return Appearance.
 */
export function defaultAppearance(theme: ChartTheme): ChartAppearance {
  return {
    colors: {
      up: theme.bid,
      down: theme.ask,
      borderUp: theme.bid,
      borderDown: theme.ask,
      wickUp: theme.bid,
      wickDown: theme.ask,
      line: theme.text,
      background: theme.background,
      backgroundBottom: null,
      gridVert: theme.grid,
      gridHorz: theme.grid,
      crosshair: theme.crosshair,
      text: theme.text,
      border: theme.border,
      watermark: theme.muted ?? theme.text,
    },
    bodyVisible: true,
    bordersVisible: false,
    wicksVisible: true,
    colorOnPreviousClose: false,
    lineWidth: 2,
    baselineLevelPercent: BASELINE_LEVEL_PERCENT,
    precision: null,
    gridVert: true,
    gridHorz: true,
    crosshairStyle: 'dashed',
    textSize: 11,
    watermark: null,
    marginTop: 0.1,
    marginBottom: 0.08,
    rightOffset: 6,
    autoScale: true,
    invertScale: false,
    lockRatio: false,
    priceOnly: false,
    scalePlacement: 'right',
    mergeCompare: false,
    lastPriceLabel: true,
    lastPriceLine: true,
    indicatorLabels: true,
  };
}

/**
 * Chooses the time zone of the time-axis labels. Intraday bars follow the
 * user's zone; daily and longer bars keep the exchange's (UTC for 24x7
 * markets) so a bar is never labelled with the neighbouring date.
 * @param timeframe Chart timeframe.
 * @param calendar Session calendar, or undefined for 24x7.
 * @param userZone Zone the user picked (IANA), or undefined for the default.
 * @return IANA zone, or null for the library's own UTC labels.
 */
export function labelTimeZone(
  timeframe: Timeframe,
  calendar: BarCalendar | undefined,
  userZone: string | undefined
): string | null {
  const exchange = calendar && !calendar.continuous ? calendar.timeZone : null;
  if (TIMEFRAME_MS[timeframe] >= TIMEFRAME_MS['1d']) return exchange;
  if (userZone === undefined) return exchange;
  return userZone === 'UTC' && exchange === null ? null : userZone;
}

/**
 * Returns whether a bar counts as rising: against its own open, or against
 * the previous bar's close when the chart colours on the previous close.
 * @param bar Bar.
 * @param previous Previous bar, or null for the first.
 * @param onPreviousClose Whether the previous close decides.
 * @return True for a rising (or unchanged) bar.
 */
export function barRises(
  bar: ChartBar,
  previous: ChartBar | null,
  onPreviousClose: boolean
): boolean {
  if (onPreviousClose && previous) return bar.close >= previous.close;
  return bar.close >= bar.open;
}
