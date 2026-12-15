/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The screener's results: the failure notice, the run
 * progress, the empty state before a screen, the column menu, the
 * virtual results table, the unavailable and error lists of the
 * finished screen and the footnotes. Pure presentation: every action
 * arrives as a callback.
 */

'use client';
import {
  type ScreenColumnPin,
  type ScreenFailure,
  type ScreenJob,
  type ScreenRow,
  type ScreenView,
} from '@joseph/contracts';
import {type ReactNode} from 'react';
import {EmptyState, Notice} from '../trading/ui/primitives';
import {columnIds, columnLabel} from './screen-model';
import {ResultsTable, type ResultColumn} from './results-table';
import type {ScreenJobState} from './use-screen-job';
import styles from './screener.module.css';

/** Props of the results panel. */
export interface ResultsPanelProps {
  /** Screen job state. */
  job: ScreenJobState;
  /** Running or finished job, or null before the first screen. */
  current: ScreenJob | null;
  /** Instruments the screen could not evaluate. */
  failed: ScreenFailure[];
  /** Shown columns, in order. */
  shownColumns: readonly ResultColumn[];
  /** Sorted rows of the current job. */
  rows: readonly ScreenRow[];
  /** Current view. */
  view: ScreenView;
  /** Column pins of the current job. */
  pins: readonly ScreenColumnPin[];
  /** Instrument selected on the chart. */
  selectedId: string;
  /** Sorts by a column. */
  sortBy: (column: string) => void;
  /** Shows or hides a column. */
  toggleColumn: (column: string, shown: boolean) => void;
  /** Opens an instrument on the chart. */
  onOpen: (instrumentId: string) => void;
}

/**
 * Renders the results panel.
 * @param props Job state, columns, rows and callbacks.
 * @return Results element.
 */
export function ResultsPanel({
  job,
  current,
  failed,
  shownColumns,
  rows,
  view,
  pins,
  selectedId,
  sortBy,
  toggleColumn,
  onOpen,
}: ResultsPanelProps): ReactNode {
  return (
    <>
      {job.error && (
        <Notice tone="danger">The screen failed: {job.error}</Notice>
      )}
      {current && (
        <div className={styles.progress} data-testid="screener-progress">
          <progress
            value={current.scanned ?? 0}
            max={Math.max(current.total ?? 0, 1)}
            aria-label="Screen progress"
          />
          <span>
            {current.status} · {current.scanned ?? 0}/{current.total ?? 0}{' '}
            scanned of {current.universe_count ?? 0} ·{' '}
            {(current.rows ?? []).length} rows · {current.excluded ?? 0}{' '}
            filtered out · {(current.unavailable ?? []).length} unavailable
            {(current.errors ?? []).length
              ? ` · ${(current.errors ?? []).length} errors`
              : ''}
          </span>
          {current.error && <Notice tone="danger">{current.error}</Notice>}
        </div>
      )}
      {!current ? (
        <EmptyState title="Build a screen">
          Pick a universe, add indicator or script columns and filters on any
          column, then scan. Screens run on the market engine; nothing is
          inferred in the browser.
        </EmptyState>
      ) : (
        <>
          <details className={styles.columnMenu}>
            <summary data-testid="screener-columns-menu">
              Columns ({shownColumns.length} shown)
            </summary>
            <div className={styles.columnList}>
              {columnIds(current.request).map(id => (
                <label key={id} className="j-check">
                  <input
                    type="checkbox"
                    data-testid={`screener-show-${id}`}
                    checked={!(view.hidden ?? []).includes(id)}
                    onChange={e => void toggleColumn(id, e.target.checked)}
                  />
                  {columnLabel(current.request, id, pins)}
                </label>
              ))}
            </div>
          </details>
          <ResultsTable
            rows={rows}
            columns={shownColumns}
            sortColumn={view.sort_column ?? null}
            sortDescending={view.sort_descending ?? true}
            selected={selectedId}
            onSort={sortBy}
            onOpen={onOpen}
          />
          {!job.running && rows.length === 0 && (
            <p className={styles.footnote}>
              No instrument passed every filter.
            </p>
          )}
          {failed.length > 0 && (
            <details className={styles.unavailable}>
              <summary>
                {(current.unavailable ?? []).length} unavailable ·{' '}
                {(current.errors ?? []).length} errors
              </summary>
              <ul className={styles.reasons}>
                {(current.unavailable ?? []).map(row => (
                  <li key={`u-${row.instrument_id}`}>
                    <strong>{row.instrument_id}</strong>: missing data —{' '}
                    {row.error}
                  </li>
                ))}
                {(current.errors ?? []).map(row => (
                  <li key={`e-${row.instrument_id}`}>
                    <strong>{row.instrument_id}</strong>: error — {row.error}
                  </li>
                ))}
              </ul>
            </details>
          )}
          <p className={styles.footnote}>
            Fixed columns come from daily bars; value columns from each script
            on its own timeframe. Missing data is listed as unavailable, never
            as a match.
          </p>
        </>
      )}
    </>
  );
}
