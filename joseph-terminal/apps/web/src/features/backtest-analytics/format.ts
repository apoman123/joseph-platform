/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Value formatting and tone for the backtest analytics
 * panel: every contract `fmt` (pct, ratio, days, currency, count) renders
 * with the repo's typographic minus, null values render as the grey em
 * dash, and the `higher_better` direction decides whether a value paints
 * green, red or stays neutral.
 */

import type {MetricFormat} from './contract';
import {getActiveIntlTag, translate} from '@joseph/i18n';

/** The typographic minus the terminal uses for negative numbers. */
const MINUS = '−';

/** The em dash standing in for a value the run could not compute. */
export const NULL_DASH = '—';

/** The CSS classes a metric value can carry. */
export type MetricTone = 'j-pos' | 'j-neg' | 'j-muted' | '';

/**
 * Formats a number with fixed or adaptive fraction digits and the
 * typographic minus.
 * @param value The number.
 * @param digits Fraction digits, or null for up to one when needed.
 * @param locale BCP-47 tag for grouping and decimals; defaults to the
 *     active interface locale.
 * @return Formatted text such as `1,234.56` or `−3.1`.
 */
export function formatNumber(
  value: number,
  digits: number | null,
  locale = getActiveIntlTag()
): string {
  const options: Intl.NumberFormatOptions =
    digits === null
      ? {maximumFractionDigits: 1}
      : {maximumFractionDigits: digits, minimumFractionDigits: digits};
  const text = new Intl.NumberFormat(locale, options).format(Math.abs(value));
  const zero =
    digits === null
      ? value === 0
      : Number(Math.abs(value).toFixed(digits)) === 0;
  return value < 0 && !zero ? `${MINUS}${text}` : text;
}

/**
 * Formats one metric value per its contract format. `pct` values are
 * fractions per the contract convention (0.0705 renders as `7.05%`).
 * @param value The metric value, null when not computable.
 * @param fmt The contract format.
 * @param currency The run's currency code for the `currency` format.
 * @return Rendered text, or the em dash for null and non-finite values.
 */
export function formatMetricValue(
  value: number | null,
  fmt: MetricFormat,
  currency: string
): string {
  if (value === null || !Number.isFinite(value)) return NULL_DASH;
  switch (fmt) {
    case 'pct':
      return `${formatNumber(value * 100, 2)}%`;
    case 'ratio':
      return formatNumber(value, 2);
    case 'days':
      return `${formatNumber(value, null)} ${translate('days', 'features-other')}`;
    case 'currency':
      return currency
        ? `${formatNumber(value, 2)} ${currency}`
        : formatNumber(value, 2);
    case 'count':
      return formatNumber(value, 0);
    default:
      return formatNumber(value, 2);
  }
}

/**
 * Decides the tone class of one metric value from its direction and sign:
 * for `higher_better` metrics a positive value is green and a negative one
 * red; for lower-is-better metrics the mapping inverts; a null direction
 * leaves the value neutral. Null values are always muted.
 * @param value The metric value, null when not computable.
 * @param higherBetter The contract direction, null when unclaimed.
 * @return `j-pos`, `j-neg`, `j-muted` or the empty string.
 */
export function metricTone(
  value: number | null,
  higherBetter: boolean | null
): MetricTone {
  if (value === null || !Number.isFinite(value)) return 'j-muted';
  if (higherBetter === null) return '';
  const positive = higherBetter ? value > 0 : value < 0;
  const negative = higherBetter ? value < 0 : value > 0;
  if (positive) return 'j-pos';
  if (negative) return 'j-neg';
  return '';
}

/**
 * Formats a series sample's value for chart tooltips and axis labels,
 * honoring the same contract formats as the metrics table.
 * @param value The sample value.
 * @param fmt The contract format of the series it belongs to.
 * @param currency The run's currency code.
 * @return Rendered text, or the em dash for non-finite values.
 */
export function formatSeriesValue(
  value: number,
  fmt: MetricFormat,
  currency: string
): string {
  if (!Number.isFinite(value)) return NULL_DASH;
  return formatMetricValue(value, fmt, currency);
}
