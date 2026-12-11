/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Visibility of drawings on chart intervals (drawing schema
 * 2, `DrawingDocument.intervals`).
 *
 * `intervals` has the contract shape of a study's interval visibility
 * (`StudyIntervals`): per unit (seconds to months) whether the drawing
 * shows, and from which count to which (both inclusive). Null shows the
 * drawing on every interval. Drawings hidden on the chart's interval are
 * not painted, hit or box-selected. The Rust drawing core
 * (`crates/drawing-core`) mirrors these rules.
 */

import type {
  StudyIntervalRange,
  StudyIntervals,
  Timeframe,
} from '@joseph/contracts';

/** Interval units of `StudyIntervals`, smallest first. */
export const DRAWING_INTERVAL_UNITS = [
  'seconds',
  'minutes',
  'hours',
  'days',
  'weeks',
  'months',
] as const;

/** One interval unit. */
export type DrawingIntervalUnit = (typeof DRAWING_INTERVAL_UNITS)[number];

/** Largest count of each unit a range may name (the "whole range"). */
export const DRAWING_INTERVAL_LIMITS: Readonly<
  Record<DrawingIntervalUnit, number>
> = {
  seconds: 59,
  minutes: 59,
  hours: 24,
  days: 366,
  weeks: 52,
  months: 12,
};

/** Contract bounds of a range's `from` and `to`. */
const RANGE_MIN = 1;
const RANGE_MAX = 366;

/**
 * Splits a chart timeframe into its unit and count.
 * @param timeframe Chart timeframe such as `15m`, `4h` or `1M`.
 * @return Unit and count, e.g. minutes 15.
 */
export function timeframeInterval(timeframe: Timeframe): {
  unit: DrawingIntervalUnit;
  count: number;
} {
  const suffix = timeframe.slice(-1);
  const count = Number(timeframe.slice(0, -1));
  const unit: DrawingIntervalUnit =
    suffix === 's'
      ? 'seconds'
      : suffix === 'm'
        ? 'minutes'
        : suffix === 'h'
          ? 'hours'
          : suffix === 'd'
            ? 'days'
            : suffix === 'w'
              ? 'weeks'
              : 'months';
  return {unit, count};
}

/**
 * Builds visibility with each unit set by a callback.
 * @param range Range of each unit.
 * @return Visibility.
 */
function build(
  range: (unit: DrawingIntervalUnit) => StudyIntervalRange
): StudyIntervals {
  return {
    seconds: range('seconds'),
    minutes: range('minutes'),
    hours: range('hours'),
    days: range('days'),
    weeks: range('weeks'),
    months: range('months'),
  };
}

/**
 * Returns visibility that shows a drawing on every interval (each unit
 * enabled over its whole range), the start of the Visibility panel.
 * @return Visibility.
 */
export function everyInterval(): StudyIntervals {
  return build(unit => ({
    enabled: true,
    from: 1,
    to: DRAWING_INTERVAL_LIMITS[unit],
  }));
}

/**
 * Returns visibility that shows a drawing only on one timeframe (the quick
 * pick "Only 4h"; also what a schema-1 `timeframe` migrates to).
 * @param timeframe Timeframe.
 * @return Visibility with only the timeframe's unit on, from and to its
 *     count.
 */
export function onlyTimeframe(timeframe: Timeframe): StudyIntervals {
  const {unit: only, count} = timeframeInterval(timeframe);
  return build(unit =>
    unit === only
      ? {enabled: true, from: count, to: count}
      : {enabled: false, from: 1, to: DRAWING_INTERVAL_LIMITS[unit]}
  );
}

/**
 * Returns visibility that shows a drawing on a timeframe and every larger
 * one (the quick pick "4h and above").
 * @param timeframe Smallest timeframe shown.
 * @return Visibility: smaller units off, the timeframe's unit from its
 *     count, larger units whole.
 */
export function fromTimeframeUp(timeframe: Timeframe): StudyIntervals {
  const {unit: base, count} = timeframeInterval(timeframe);
  const baseIndex = DRAWING_INTERVAL_UNITS.indexOf(base);
  return build(unit => {
    const index = DRAWING_INTERVAL_UNITS.indexOf(unit);
    const limit = DRAWING_INTERVAL_LIMITS[unit];
    if (index < baseIndex) return {enabled: false, from: 1, to: limit};
    if (index === baseIndex) return {enabled: true, from: count, to: limit};
    return {enabled: true, from: 1, to: limit};
  });
}

/**
 * Returns whether visibility shows every interval (equivalent to null).
 * @param intervals Visibility, or null.
 * @return True for null or every unit enabled over its whole range.
 */
export function showsEveryInterval(
  intervals: StudyIntervals | null | undefined
): boolean {
  if (!intervals) return true;
  return DRAWING_INTERVAL_UNITS.every(unit => {
    const range = intervals[unit];
    return (
      range.enabled &&
      range.from <= 1 &&
      range.to >= DRAWING_INTERVAL_LIMITS[unit]
    );
  });
}

/**
 * Returns whether interval visibility shows a timeframe.
 * @param intervals Visibility, or null/undefined for every interval.
 * @param timeframe Chart timeframe.
 * @return True when unrestricted, or the timeframe's unit is enabled and
 *     its count lies within the unit's range.
 */
export function shownOnTimeframe(
  intervals: StudyIntervals | null | undefined,
  timeframe: Timeframe
): boolean {
  if (!intervals) return true;
  // A timeframe that cannot be read (not a positive count and a unit
  // suffix) shows the drawing, as in the Rust core.
  if (!/^[1-9]\d*[smhdwM]$/.test(timeframe)) return true;
  const {unit, count} = timeframeInterval(timeframe);
  const range = intervals[unit];
  return range.enabled && range.from <= count && count <= range.to;
}

/**
 * Checks whether a value is a well-formed `StudyIntervals` (untrusted
 * input such as an import).
 * @param value Candidate.
 * @return True when every unit has a boolean `enabled` and integer `from`
 *     and `to` within the contract bounds, and no other keys.
 */
export function isDrawingIntervals(value: unknown): value is StudyIntervals {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    return false;
  }
  // Each key is checked below.
  const record = value as Record<string, unknown>;
  if (Object.keys(record).length !== DRAWING_INTERVAL_UNITS.length) {
    return false;
  }
  return DRAWING_INTERVAL_UNITS.every(unit => {
    const range = record[unit];
    if (!range || typeof range !== 'object' || Array.isArray(range)) {
      return false;
    }
    // Fields are type-checked below.
    const r = range as Record<string, unknown>;
    const bounded = (n: unknown) =>
      Number.isInteger(n) && Number(n) >= RANGE_MIN && Number(n) <= RANGE_MAX;
    return (
      Object.keys(r).length === 3 &&
      typeof r.enabled === 'boolean' &&
      bounded(r.from) &&
      bounded(r.to)
    );
  });
}

/**
 * Describes visibility for tooltips and the object tree.
 * @param intervals Visibility, or null.
 * @return "All intervals", or the enabled units with their ranges.
 */
export function describeIntervals(
  intervals: StudyIntervals | null | undefined
): string {
  if (showsEveryInterval(intervals) || !intervals) return 'All intervals';
  const short: Readonly<Record<DrawingIntervalUnit, string>> = {
    seconds: 's',
    minutes: 'm',
    hours: 'h',
    days: 'D',
    weeks: 'W',
    months: 'M',
  };
  const parts = DRAWING_INTERVAL_UNITS.filter(
    unit => intervals[unit].enabled
  ).map(unit => {
    const {from, to} = intervals[unit];
    return from === to
      ? `${from}${short[unit]}`
      : `${from}${short[unit]}–${to}${short[unit]}`;
  });
  return parts.length === 0 ? 'No intervals' : parts.join(', ');
}
