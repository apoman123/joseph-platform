/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pine Logs panel: the `log.info`, `log.warning` and
 * `log.error` entries of the active chart's Pine studies, newest first,
 * with the bar time, the bar index and the source line, and each study's
 * runtime error. Levels, the study and a text search filter the list; a
 * row of the forming bar is marked as such, since the next run replaces
 * it. The entries come from the studies' last results, so the panel
 * follows every run without a request of its own.
 */

'use client';
import {activeChart, type StudyState} from '@joseph/terminal-shell';
import type {PineLog} from '@joseph/contracts';
import {createElement, useState, type ReactElement} from 'react';
import {useTranslation} from 'react-i18next';
import type {TerminalRuntime} from '../composition/runtime';
import {shellManifest} from '../features/shell/manifest';
import {formatBarTime} from './format';
import {pythonState} from './python-state';
import {useStore, type WebFeature} from './react-bindings';
import {studyCatalog, studyName} from './study-catalog';
import {studyIssues, type StudyIssue} from './study-issues';
import styles from './pine-logs.module.css';

/** Slot id of the Pine Logs panel. */
export const PINE_LOGS_PANEL = 'shell.pine-logs';

/** Log levels in the order the filter lists them. */
export const LOG_LEVELS = ['info', 'warning', 'error'] as const;

/** A log level. */
export type LogLevel = (typeof LOG_LEVELS)[number];

/** One row of the panel. */
export interface LogRow {
  /** Unique key. */
  key: string;
  /** Study id. */
  studyId: string;
  /** Study name. */
  study: string;
  /** Level. */
  level: LogLevel;
  /** Bar time (UTC ms), or null for a run failure. */
  timeMs: number | null;
  /** Bar index, or null. */
  barIndex: number | null;
  /** Source line, or null. */
  line: number | null;
  /** Message. */
  message: string;
  /** Whether the entry is of the forming bar. */
  provisional: boolean;
}

/** Filters of the panel. */
export interface LogFilter {
  /** Levels shown. */
  levels: ReadonlySet<LogLevel>;
  /** Study id, or null for every study. */
  studyId: string | null;
  /** Text the message must contain (any case). */
  text: string;
}

/**
 * Reads a log level.
 * @param value Level from a result.
 * @return The level (`info` for anything unknown).
 */
function levelOf(value: unknown): LogLevel {
  return value === 'warning' || value === 'error' ? value : 'info';
}

/**
 * Collects the log rows of a chart's studies, newest first.
 * @param studies The chart's studies.
 * @param logs Pine logs by study id.
 * @param issues Failed runs by study id.
 * @param names Legend name of a study.
 * @return Rows: runtime errors first, then log entries by bar time.
 */
export function logRows(
  studies: readonly StudyState[],
  logs: (studyId: string) => readonly PineLog[] | undefined,
  issues: (studyId: string) => StudyIssue | undefined,
  names: (study: StudyState) => string
): LogRow[] {
  const failures: LogRow[] = [];
  const rows: LogRow[] = [];
  for (const study of studies) {
    const name = names(study);
    const issue = issues(study.study_id);
    if (issue) {
      const where = issue.diagnostics.find(item => item.line > 0);
      failures.push({
        key: `${study.study_id}:error`,
        studyId: study.study_id,
        study: name,
        level: 'error',
        timeMs: null,
        barIndex: null,
        line: where?.line ?? null,
        message: where?.message ?? issue.message,
        provisional: false,
      });
    }
    (logs(study.study_id) ?? []).forEach((entry, index) => {
      rows.push({
        key: `${study.study_id}:${index}`,
        studyId: study.study_id,
        study: name,
        level: levelOf(entry.level),
        timeMs: entry.time_ms,
        barIndex: entry.bar_index,
        line: entry.line,
        message: entry.message,
        provisional: entry.provisional === true,
      });
    });
  }
  rows.sort(
    (a, b) =>
      (b.timeMs ?? 0) - (a.timeMs ?? 0) || (b.barIndex ?? 0) - (a.barIndex ?? 0)
  );
  return [...failures, ...rows];
}

/**
 * Applies the panel's filters.
 * @param rows Rows.
 * @param filter Filters.
 * @return Rows that pass.
 */
export function filterLogs(
  rows: readonly LogRow[],
  filter: LogFilter
): LogRow[] {
  const text = filter.text.trim().toLowerCase();
  return rows.filter(
    row =>
      filter.levels.has(row.level) &&
      (filter.studyId === null || row.studyId === filter.studyId) &&
      (!text || row.message.toLowerCase().includes(text))
  );
}

/** Most rows the panel renders. */
const MAX_ROWS = 2000;

/**
 * Renders the Pine Logs of the active chart.
 * @param props Runtime.
 * @return Panel.
 */
export function PineLogsPanel({
  runtime,
}: {
  runtime: TerminalRuntime;
}): ReactElement {
  const {t} = useTranslation('shell');
  const workspace = useStore(runtime.workspace);
  const results = useStore(pythonState(runtime).results);
  const issues = useStore(studyIssues(runtime));
  const catalog = useStore(studyCatalog(runtime));
  const chart = activeChart(workspace);
  const [levels, setLevels] = useState<ReadonlySet<LogLevel>>(
    new Set(LOG_LEVELS)
  );
  const [studyId, setStudyId] = useState<string | null>(null);
  const [text, setText] = useState('');
  const key = (id: string) => `${chart.chart_id}:${id}`;
  const pine = chart.studies.filter(
    study =>
      results[key(study.study_id)]?.pine ||
      issues[key(study.study_id)] !== undefined
  );
  const rows = logRows(
    pine,
    id => results[key(id)]?.pine?.logs,
    id => issues[key(id)],
    study => studyName(catalog, study)
  );
  const shown = filterLogs(rows, {levels, studyId, text});
  const toggle = (level: LogLevel) =>
    void setLevels(current => {
      const next = new Set(current);
      if (next.has(level)) next.delete(level);
      else next.add(level);
      return next;
    });
  return (
    <section
      className={styles.panel}
      aria-label={t('Pine Logs')}
      data-testid="pine-logs"
    >
      <div
        className={styles.toolbar}
        role="toolbar"
        aria-label={t('Log filters')}
      >
        {LOG_LEVELS.map(level => (
          <label key={level} className="j-check">
            <input
              type="checkbox"
              checked={levels.has(level)}
              onChange={() => void toggle(level)}
              aria-label={`Show ${level}`}
            />
            {level}
          </label>
        ))}
        <select
          className="j-select"
          aria-label={t('Study')}
          value={studyId ?? ''}
          onChange={event => void setStudyId(event.target.value || null)}
        >
          <option value="">{t('All studies')}</option>
          {pine.map(study => (
            <option key={study.study_id} value={study.study_id}>
              {studyName(catalog, study)}
            </option>
          ))}
        </select>
        <input
          className="j-input"
          type="search"
          placeholder={t('Filter messages')}
          aria-label={t('Filter messages')}
          value={text}
          onChange={event => void setText(event.target.value)}
        />
        <span className="j-muted" data-testid="pine-logs-count">
          {shown.length} of {rows.length}
        </span>
      </div>
      {rows.length === 0 ? (
        <p className={styles.empty}>
          {t(
            'No Pine logs on this chart. Add a Pine study that calls log.info(), log.warning() or log.error().'
          )}
        </p>
      ) : (
        <ol className={styles.list}>
          {shown.slice(0, MAX_ROWS).map(row => (
            <li
              key={row.key}
              className={styles.row}
              data-level={row.level}
              data-testid="pine-log-row"
            >
              <span className={styles.level}>{row.level}</span>
              <time className={`${styles.time} j-tabular`}>
                {row.timeMs === null
                  ? t('run')
                  : formatBarTime(chart.timeframe, row.timeMs)}
              </time>
              <span className={`${styles.meta} j-muted`}>
                {row.study}
                {row.barIndex !== null &&
                  ` · ${t('bar {{index}}', {index: row.barIndex})}`}
                {row.line !== null &&
                  ` · ${t('line {{index}}', {index: row.line})}`}
                {row.provisional && ` · ${t('forming bar')}`}
              </span>
              <span className={styles.message}>{row.message}</span>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}

/**
 * Registers the Pine Logs bottom panel.
 * @param runtime Terminal runtime.
 * @return Shell feature with an open command and the panel.
 */
export function pineLogsFeature(runtime: TerminalRuntime): WebFeature {
  return {
    manifest: shellManifest(
      PINE_LOGS_PANEL,
      'Pine Logs',
      'log.* output and runtime errors of the Pine studies on the chart.',
      {uiSlots: ['bottom-panel']}
    ),
    activate(ctx) {
      ctx.commands.register({
        id: 'pine.logs',
        title: 'Open Pine Logs',
        run: () =>
          ctx.commands.execute('shell.showPanel', {
            slot: 'bottom-panel',
            id: PINE_LOGS_PANEL,
          }),
      });
      return ctx.slots.contribute('bottom-panel', {
        id: PINE_LOGS_PANEL,
        title: 'Pine Logs',
        order: 22,
        icon: 'scroll-text',
        view: () => createElement(PineLogsPanel, {runtime}),
      });
    },
  };
}
