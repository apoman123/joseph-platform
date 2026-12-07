/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Study presentation (`StudyState.style`, workspace schema
 * v3): the defaults of a new study, the interval units of chart
 * timeframes and whether a study shows on one, and the v2 → v3 migration
 * that gives saved studies their style.
 *
 * The migration also pins the defaults of retired Python built-ins that
 * differ from the engine's current ones: `builtin:sma` and `builtin:ema`
 * defaulted to length 20, the OpenTern built-ins that replaced them to 9,
 * so a saved study without a `length` input keeps length 20.
 */

import type {
  StudyIntervalRange,
  StudyIntervals,
  StudyStyle,
  Timeframe,
} from '@joseph/contracts';

/** Interval units of `StudyIntervals`, in dialog order. */
export const INTERVAL_UNITS = [
  'seconds',
  'minutes',
  'hours',
  'days',
  'weeks',
  'months',
] as const;

/** One interval unit. */
export type IntervalUnit = (typeof INTERVAL_UNITS)[number];

/** Largest count of each unit a range may name. */
export const INTERVAL_LIMITS: Readonly<Record<IntervalUnit, number>> = {
  seconds: 59,
  minutes: 59,
  hours: 24,
  days: 366,
  weeks: 52,
  months: 12,
};

/**
 * Retired Python built-in defaults that differ from the built-ins that took
 * their ids, pinned by the v2 → v3 migration.
 */
export const RETIRED_DEFAULTS: Readonly<
  Record<string, Readonly<Record<string, unknown>>>
> = {
  'builtin:sma': {length: 20},
  'builtin:ema': {length: 20},
};

/**
 * Returns the style of a new study: no overrides, default precision,
 * labels and status line on, shown on every interval.
 * @return A fresh style object.
 */
export function defaultStudyStyle(): StudyStyle {
  return {
    plots: {},
    levels: {},
    fills: {},
    precision: null,
    scale_labels: true,
    status_values: true,
    status_inputs: true,
    intervals: null,
  };
}

/**
 * Returns interval visibility that shows a study everywhere, the starting
 * point of the Visibility tab.
 * @return Every unit enabled over its whole range.
 */
export function allIntervals(): StudyIntervals {
  /**
   * Returns the whole range of one unit.
   * @param unit Interval unit.
   * @return Enabled range from 1 to the unit's limit.
   */
  function whole(unit: IntervalUnit): StudyIntervalRange {
    return {enabled: true, from: 1, to: INTERVAL_LIMITS[unit]};
  }
  return {
    seconds: whole('seconds'),
    minutes: whole('minutes'),
    hours: whole('hours'),
    days: whole('days'),
    weeks: whole('weeks'),
    months: whole('months'),
  };
}

/**
 * Splits a chart timeframe into its unit and count.
 * @param timeframe Chart timeframe such as `15m` or `1M`.
 * @return The unit and count, e.g. minutes 15.
 */
export function intervalOf(timeframe: Timeframe): {
  unit: IntervalUnit;
  count: number;
} {
  const suffix = timeframe.slice(-1);
  const count = Number(timeframe.slice(0, -1));
  const unit: IntervalUnit =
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
 * Tells whether a study shows on a chart timeframe.
 * @param style Study style.
 * @param timeframe Chart timeframe.
 * @return True when no interval visibility is set or the timeframe's unit
 *     is enabled and its count lies within the unit's range.
 */
export function shownOnInterval(
  style: Pick<StudyStyle, 'intervals'> | undefined,
  timeframe: Timeframe
): boolean {
  const intervals = style?.intervals;
  if (!intervals) return true;
  const {unit, count} = intervalOf(timeframe);
  const range = intervals[unit];
  return range.enabled && count >= range.from && count <= range.to;
}

/**
 * Reads a plain object, or nothing.
 * @param value Untrusted value.
 * @return The object, or null for arrays and non-objects.
 */
function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

/**
 * Completes a stored study's style with the defaults: a missing or
 * malformed style becomes the default one and missing fields are filled.
 * @param study Study candidate.
 * @return The study with a complete style; other fields untouched.
 */
export function withStudyStyle<T extends object>(
  study: T
): T & {style: StudyStyle} {
  // The stored fields are untrusted; the contract checks reject malformed
  // ones, this only fills in what is missing.
  const stored = (record((study as {style?: unknown}).style) ??
    {}) as Partial<StudyStyle>;
  const style: StudyStyle = {...defaultStudyStyle(), ...stored};
  return {...study, style};
}

/**
 * Migrates one schema v2 study: completes its style and, when it had none
 * (it was saved before schema v3), pins retired defaults.
 * @param raw Study candidate.
 * @return The v3 candidate; non-objects unchanged. A study that already
 *     has a style keeps its inputs, so the migration can run repeatedly.
 */
export function migrateStudyV2(raw: unknown): unknown {
  const study = record(raw);
  if (!study) return raw;
  const pinned = RETIRED_DEFAULTS[String(study.script_id)];
  const inputs = record(study.inputs);
  const migrated = withStudyStyle(study);
  if (pinned && inputs && !record(study.style)) {
    migrated.inputs = {...pinned, ...inputs};
  }
  return migrated;
}

/**
 * Migrates a schema v2 workspace candidate to schema v3: every study gets
 * its style and the retired defaults are pinned. Shapes it does not
 * recognize are passed through for `validateWorkspace` to reject.
 * @param raw Parsed v2 document.
 * @return v3 candidate, not yet validated.
 */
export function migrateWorkspaceV2(raw: unknown): unknown {
  const doc = record(raw);
  if (!doc || !Array.isArray(doc.charts)) return raw;
  const charts = doc.charts.map(value => {
    const chart = record(value);
    if (!chart || !Array.isArray(chart.studies)) return value;
    return {...chart, studies: chart.studies.map(migrateStudyV2)};
  });
  return {...doc, schema_version: 3, charts};
}
