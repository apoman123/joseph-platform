/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The screener's results: a sortable table that draws only
 * the rows in view (fixed row height, spacer rows above and below), so a
 * screen of ten thousand instruments scrolls like one of ten.
 */

'use client';
import type {ScreenRow} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useState, type ReactNode} from 'react';
import {InstrumentLabel} from '../trading/ui/primitives';
import {formatCell} from './screen-model';
import styles from './screener.module.css';

/** Height of one row in pixels (matches `.resultRow` in the stylesheet). */
export const ROW_HEIGHT = 28;

/** Rows drawn above and below the visible ones. */
const OVERSCAN = 8;

/** Viewport height assumed before the browser lays the table out. */
const FALLBACK_HEIGHT = 420;

/** Tallest the table's viewport grows, in pixels. */
const MAX_HEIGHT = 420;

/** One shown column. */
export interface ResultColumn {
  /** Column id. */
  id: string;
  /** Header label. */
  label: string;
}

/** Props of `ResultsTable`. */
export interface ResultsTableProps {
  /** Rows in display order (already sorted). */
  rows: readonly ScreenRow[];
  /** Shown columns, in order. */
  columns: readonly ResultColumn[];
  /** Column the rows sort by, or null. */
  sortColumn: string | null;
  /** Whether the sort is descending. */
  sortDescending: boolean;
  /** Selected instrument, highlighted. */
  selected: string | null;
  /**
   * Sorts by a column (the same column again flips the direction).
   * @param column Column id.
   */
  onSort(column: string): void;
  /**
   * Opens an instrument on the chart.
   * @param instrumentId Instrument id.
   */
  onOpen(instrumentId: string): void;
}

/**
 * Returns the range of rows to draw.
 * @param count Rows.
 * @param scrollTop Scroll offset in pixels.
 * @param height Viewport height in pixels.
 * @return `[first, end)` row indexes.
 */
export function visibleRange(
  count: number,
  scrollTop: number,
  height: number
): [number, number] {
  const first = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - OVERSCAN);
  const shown = Math.ceil((height || FALLBACK_HEIGHT) / ROW_HEIGHT);
  return [first, Math.min(count, first + shown + 2 * OVERSCAN)];
}

/**
 * Renders the results table.
 * @param props Rows, columns, sorting and callbacks.
 * @return Element.
 */
export function ResultsTable({
  rows,
  columns,
  sortColumn,
  sortDescending,
  selected,
  onSort,
  onOpen,
}: ResultsTableProps): ReactNode {
  const [scrollTop, setScrollTop] = useState(0);
  const [height, setHeight] = useState(0);
  const [first, end] = visibleRange(rows.length, scrollTop, height);
  const span = columns.length + 1;
  return (
    <div
      className={styles.results}
      data-testid="screener-results"
      // A scroll box in the panel's grid would shrink to nothing without a
      // definite height: header and rows up to the maximum.
      style={{height: Math.min(MAX_HEIGHT, (rows.length + 1) * ROW_HEIGHT + 4)}}
      onScroll={e => {
        setScrollTop(e.currentTarget.scrollTop);
        setHeight(e.currentTarget.clientHeight);
      }}
    >
      <table
        className={`j-table ${styles.table}`}
        aria-label={translate('Screener results', 'features-other')}
        aria-rowcount={rows.length + 1}
      >
        <thead>
          <tr>
            <th className={styles.sticky}>
              {translate('Instrument', 'features-other')}
            </th>
            {columns.map(column => {
              const sorted = sortColumn === column.id;
              return (
                <th
                  key={column.id}
                  className={`j-num ${styles.sticky}`}
                  aria-sort={
                    sorted
                      ? sortDescending
                        ? 'descending'
                        : 'ascending'
                      : 'none'
                  }
                >
                  <button
                    type="button"
                    className={styles.sortButton}
                    data-testid={`screener-sort-${column.id}`}
                    onClick={() => void onSort(column.id)}
                  >
                    {column.label}
                    {sorted ? (sortDescending ? ' ▼' : ' ▲') : ''}
                  </button>
                </th>
              );
            })}
          </tr>
        </thead>
        <tbody>
          {first > 0 && (
            <tr aria-hidden="true">
              <td colSpan={span} style={{height: first * ROW_HEIGHT}} />
            </tr>
          )}
          {rows.slice(first, end).map((row, offset) => {
            const id = row.instrument_id;
            const open = () => void onOpen(id);
            return (
              <tr
                key={id}
                tabIndex={0}
                className={styles.resultRow}
                aria-rowindex={first + offset + 2}
                aria-selected={selected === id}
                data-testid={`screener-row-${id}`}
                title={translate('Open on the chart', 'features-other')}
                onClick={open}
                onKeyDown={e => e.key === 'Enter' && void open()}
              >
                <td>
                  <InstrumentLabel instrumentId={id} />
                </td>
                {columns.map(column => (
                  <td key={column.id} className="j-num" data-column={column.id}>
                    {formatCell(column.id, row.values[column.id])}
                  </td>
                ))}
              </tr>
            );
          })}
          {end < rows.length && (
            <tr aria-hidden="true">
              <td
                colSpan={span}
                style={{height: (rows.length - end) * ROW_HEIGHT}}
              />
            </tr>
          )}
        </tbody>
      </table>
    </div>
  );
}
