/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Unit tests for the analytics formatters: every contract
 * format (pct, ratio, days, currency, count), the null grey dash and the
 * higher_better green/red tone mapping.
 */

import {describe, expect, it} from 'vitest';
import {
  NULL_DASH,
  formatMetricValue,
  formatNumber,
  formatSeriesValue,
  metricTone,
} from './format';

describe('formatNumber', () => {
  it('formats with fixed fraction digits and thousands separators', () => {
    expect(formatNumber(1234.5, 2)).toBe('1,234.50');
    expect(formatNumber(9, 0)).toBe('9');
  });

  it('uses the typographic minus for negative values', () => {
    expect(formatNumber(-3.25, 2)).toBe('−3.25');
  });

  it('never paints a zero as negative', () => {
    expect(formatNumber(-0.001, 2)).toBe('0.00');
  });

  it('formats with adaptive digits when null is given', () => {
    expect(formatNumber(383, null)).toBe('383');
    expect(formatNumber(2.5, null)).toBe('2.5');
  });
});

describe('formatMetricValue', () => {
  it('renders pct values as percentages with two digits', () => {
    expect(formatMetricValue(0.0705, 'pct', 'USD')).toBe('7.05%');
    expect(formatMetricValue(-0.1234, 'pct', 'USD')).toBe('−12.34%');
  });

  it('renders ratio values with two digits', () => {
    expect(formatMetricValue(1.5, 'ratio', 'USD')).toBe('1.50');
    expect(formatMetricValue(-0.2, 'ratio', 'USD')).toBe('−0.20');
  });

  it('renders days values with a unit suffix', () => {
    expect(formatMetricValue(383, 'days', 'USD')).toBe('383 days');
  });

  it('renders currency values with the run currency', () => {
    expect(formatMetricValue(10704.97, 'currency', 'USD')).toBe(
      '10,704.97 USD'
    );
    expect(formatMetricValue(100, 'currency', '')).toBe('100.00');
  });

  it('renders count values as integers', () => {
    expect(formatMetricValue(42, 'count', 'USD')).toBe('42');
  });

  it('renders null and non-finite values as the grey dash', () => {
    expect(formatMetricValue(null, 'pct', 'USD')).toBe(NULL_DASH);
    expect(formatMetricValue(Number.NaN, 'ratio', 'USD')).toBe(NULL_DASH);
    expect(formatMetricValue(Number.POSITIVE_INFINITY, 'count', 'USD')).toBe(
      NULL_DASH
    );
  });
});

describe('formatSeriesValue', () => {
  it('delegates to the metric formatter for finite values', () => {
    expect(formatSeriesValue(0.5, 'pct', 'USD')).toBe('50.00%');
  });

  it('renders non-finite samples as the dash', () => {
    expect(formatSeriesValue(Number.NaN, 'currency', 'USD')).toBe(NULL_DASH);
  });
});

describe('metricTone', () => {
  it('paints positive higher-better values green', () => {
    expect(metricTone(0.07, true)).toBe('j-pos');
  });

  it('paints negative higher-better values red', () => {
    expect(metricTone(-0.19, true)).toBe('j-neg');
  });

  it('inverts the mapping for lower-is-better metrics', () => {
    expect(metricTone(0.4, false)).toBe('j-neg');
    expect(metricTone(-0.4, false)).toBe('j-pos');
  });

  it('leaves values neutral when the direction is unclaimed', () => {
    expect(metricTone(5, null)).toBe('');
    expect(metricTone(-5, null)).toBe('');
  });

  it('mutes null and non-finite values regardless of direction', () => {
    expect(metricTone(null, true)).toBe('j-muted');
    expect(metricTone(Number.NaN, false)).toBe('j-muted');
  });

  it('keeps exact zeros neutral', () => {
    expect(metricTone(0, true)).toBe('');
    expect(metricTone(0, false)).toBe('');
  });
});
