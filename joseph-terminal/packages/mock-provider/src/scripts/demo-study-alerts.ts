/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO mirror of the engine's study alert conditions (an
 * alert job's `study`): which outputs of a study run fire the job. A plot
 * compared with a value or another plot fires like a price alert (a
 * crossing needs the plot to come from the other side); an alert condition
 * fires on its own events; "any alert() call" fires on `alert()` events
 * (and on Python events, which carry no source).
 */

import type {
  AlertJobInput,
  PlotSeries,
  ScriptAlertEvent,
} from '@joseph/contracts';

/** A study condition as the API takes it. */
export type DemoStudyCondition = NonNullable<AlertJobInput['study']>;

/** Operator words, as in the price alert summaries. */
const OPERATOR_WORDS: Readonly<Record<string, string>> = {
  crossing: 'crossing',
  crossing_up: 'crossing up',
  crossing_down: 'crossing down',
  greater_than: 'greater than',
  less_than: 'less than',
};

/**
 * Checks a study condition's fields like the engine.
 * @param study Condition.
 * @return Error message, or null when valid.
 */
export function studyProblem(study: DemoStudyCondition): string | null {
  const plotFields = [
    study.plot,
    study.operator,
    study.value,
    study.other_plot,
  ];
  if (study.kind === 'plot') {
    if (
      !study.plot ||
      !study.operator ||
      (study.value == null) === (study.other_plot == null) ||
      study.name != null
    ) {
      return 'a plot condition needs a plot, an operator and either a value or another plot';
    }
    return null;
  }
  if (study.kind === 'alertcondition') {
    if (!study.name || plotFields.some(f => f != null)) {
      return "an alertcondition condition needs only the condition's name";
    }
    return null;
  }
  if (plotFields.some(f => f != null) || study.name != null) {
    return 'an alert() condition takes no plot, operator, value or name';
  }
  return null;
}

/**
 * Summarizes a study condition, e.g. `RSI crossing up 70`.
 * @param study Condition.
 * @return Summary.
 */
export function studySummary(study: DemoStudyCondition): string {
  if (study.kind === 'alertcondition') return study.name ?? '';
  if (study.kind === 'alert') return 'Any alert() call';
  const words = OPERATOR_WORDS[study.operator ?? ''] ?? study.operator ?? '';
  return `${study.plot ?? ''} ${words} ${study.other_plot ?? formatLevel(study.value ?? '')}`;
}

/**
 * Formats a decimal level without trailing zeros (`70.50` → `70.5`).
 * @param value Decimal string.
 * @return Text.
 */
function formatLevel(value: string): string {
  return value.includes('.') ? value.replace(/\.?0+$/, '') : value;
}

/**
 * Lists the events of a study run that fire a job with this condition.
 * @param study Condition, or null for every event.
 * @param plots The run's plots.
 * @param alerts The run's alert events.
 * @return Events, oldest first.
 * @throws `Error` when a plot the condition names is missing.
 */
export function studyEvents(
  study: DemoStudyCondition | null | undefined,
  plots: readonly PlotSeries[],
  alerts: readonly ScriptAlertEvent[]
): ScriptAlertEvent[] {
  if (!study) return [...alerts];
  if (study.kind === 'alert') {
    return alerts.filter(e => e.source == null || e.source === 'alert');
  }
  if (study.kind === 'alertcondition') {
    return alerts.filter(
      e =>
        e.name === study.name &&
        (e.source == null || e.source === 'alertcondition')
    );
  }
  const find = (name: string) => {
    const plot = plots.find(p => p.name === name);
    if (!plot) throw new Error(`the script has no plot named "${name}"`);
    return plot;
  };
  const main = find(study.plot ?? '');
  const other = study.other_plot ? find(study.other_plot) : null;
  const otherAt = new Map(
    (other?.points ?? []).map(point => [point.time_ms, point.value])
  );
  const level = study.value != null ? Number(study.value) : null;
  const operator = study.operator ?? 'crossing';
  const events: ScriptAlertEvent[] = [];
  let side = 0;
  for (const point of main.points) {
    const a = point.value;
    const b = other ? otherAt.get(point.time_ms) : level;
    if (a == null || b == null) continue;
    const previous = side;
    if (a > b) side = 1;
    else if (a < b) side = -1;
    const up = previous === -1 && side === 1;
    const down = previous === 1 && side === -1;
    const hit =
      operator === 'greater_than'
        ? a > b
        : operator === 'less_than'
          ? a < b
          : operator === 'crossing_up'
            ? up
            : operator === 'crossing_down'
              ? down
              : up || down;
    if (hit) {
      events.push({
        name: operator,
        message: studySummary(study),
        time_ms: point.time_ms,
        severity: 'INFO',
      });
    }
  }
  return events;
}
