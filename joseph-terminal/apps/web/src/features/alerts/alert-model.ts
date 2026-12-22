/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Alert job view model shared by the alert manager, the
 * alert dialog and the chart: condition choices, list titles and states,
 * and the saveable request of a stored job.
 */

import type {
  AlertJob,
  AlertJobInput,
  CatalogInput,
  CatalogScript,
  PriceCondition,
  ScriptVersion,
  Timeframe,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';

/** Timeframes offered for alert conditions. */
export const ALERT_TIMEFRAMES: readonly Timeframe[] = [
  '1m',
  '5m',
  '15m',
  '1h',
  '4h',
  '1d',
];

/** How often a job fires. */
export type AlertFrequency = NonNullable<AlertJobInput['frequency']>;

/** Frequency choices with their labels, in the dialog's order. */
export const FREQUENCY_LABELS: Readonly<Record<AlertFrequency, string>> = {
  only_once: 'Only once',
  once_per_bar: 'Once per bar',
  once_per_bar_close: 'Once per bar close',
  every_time: 'Every time',
};

/** Price operators with their labels. */
export const OPERATOR_LABELS: Readonly<
  Record<PriceCondition['operator'], string>
> = {
  crossing: 'Crossing',
  crossing_up: 'Crossing up',
  crossing_down: 'Crossing down',
  greater_than: 'Greater than',
  less_than: 'Less than',
};

/** Price sources with their labels. */
export const SOURCE_LABELS: Readonly<
  Record<NonNullable<PriceCondition['source']>, string>
> = {
  close: 'Last price',
  open: 'Open',
  high: 'High',
  low: 'Low',
  hl2: 'HL2',
  hlc3: 'HLC3',
  ohlc4: 'OHLC4',
};

/** Expiry choices in days (`never` and `keep` aside). */
export const EXPIRY_DAYS: readonly number[] = [1, 7, 30, 90, 365];

/** One day in milliseconds. */
export const DAY_MS = 86_400_000;

/** Contract `DecimalString`. */
export const DECIMAL = /^-?(0|[1-9][0-9]*)(\.[0-9]+)?$/;

/** Placeholders a message may use. */
export const PLACEHOLDER_HINT =
  '{{ticker}} {{exchange}} {{interval}} {{open}} {{high}} {{low}} {{close}} {{volume}} {{time}} {{timenow}}';

/** A condition the dialog can choose. */
export interface AlertCondition {
  /** Catalog id or owned slug. */
  scriptId: string;
  /** 0 for catalog scripts, else the pinned owned version. */
  version: number;
  /** Display title. */
  title: string;
  /** Description for the choice list. */
  description: string;
  /** Declared inputs (owned scripts: their default values). */
  inputs: Record<string, CatalogInput | undefined>;
}

/**
 * Describes a catalog alert as a dialog choice.
 * @param entry Catalog script.
 * @return Condition choice.
 */
export function catalogCondition(entry: CatalogScript): AlertCondition {
  return {
    scriptId: entry.script_id,
    version: 0,
    title: entry.title,
    description: entry.description,
    inputs: entry.inputs,
  };
}

/**
 * Describes an owned script as a dialog choice; its defaults become
 * free-form inputs.
 * @param script Owned alert, indicator or strategy version.
 * @return Condition choice.
 */
export function ownedCondition(script: ScriptVersion): AlertCondition {
  return {
    scriptId: script.script_id,
    version: script.version,
    title: `${script.name} (v${script.version})`,
    description: translate('Your {{kind}} script', 'features-other', {
      kind: script.kind,
    }),
    inputs: Object.fromEntries(
      Object.entries(script.defaults ?? {}).map(([name, value]) => [
        name,
        {
          default: value,
          title: name,
          minimum: null,
          maximum: null,
          options: null,
          step: null,
          group: '',
          tooltip: '',
        },
      ])
    ),
  };
}

/**
 * Returns the list title of a job: the first non-empty line of its
 * message, else its condition's title.
 * @param job Alert job.
 * @return Title.
 */
export function alertTitle(job: AlertJob): string {
  const line = (job.message ?? '')
    .split('\n')
    .map(text => text.trim())
    .find(text => text.length > 0);
  return (
    line ?? (job.title || job.script_id || translate('Alert', 'features-other'))
  );
}

/**
 * Returns a job's status label: Error, Paused, Triggered, Expired or Active.
 * @param job Alert job.
 * @return Label.
 */
export function alertStatus(job: AlertJob): string {
  if (job.last_error) return 'Error';
  if (!job.enabled) return 'Paused';
  if (job.state === 'triggered') return 'Triggered';
  if (job.state === 'expired') return 'Expired';
  return 'Active';
}

/**
 * Rebuilds a job's saveable request, keeping every configured field.
 * @param job Stored job.
 * @param enabled Whether the saved job evaluates.
 * @return Alert job request.
 */
export function jobInput(job: AlertJob, enabled: boolean): AlertJobInput {
  const price = job.condition === 'price';
  return {
    condition: job.condition ?? 'script',
    script_id: price ? null : job.script_id,
    version: price ? 0 : job.version,
    price: price ? job.price : null,
    instrument_id: job.instrument_id,
    tf: job.tf,
    inputs: price ? {} : (job.inputs ?? {}),
    subscription_ids: job.subscription_ids ?? [],
    enabled,
    history_bars: job.history_bars ?? 500,
    frequency: job.frequency ?? 'once_per_bar_close',
    expires_ms: job.expires_ms ?? null,
    message: job.message ?? '',
    ...(job.study && !price ? {study: job.study} : {}),
    ...(job.sound ? {sound: job.sound} : {}),
  };
}
