/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The correlation heatmap of the Multi Report summary: a
 * DOM grid over the bundle's `labels` × `matrix`, capped at the 100-label
 * budget, coloured on the diverging ±1 scale, with a sticky header row
 * and the average pairwise correlation beside it.
 */

'use client';
import type {MultiCorrelation} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import type {ReactNode} from 'react';
import {
  correlationColor,
  correlationGrid,
  fraction,
  MISSING_TEXT,
} from '../multi-report-model';
import styles from '../multi.module.css';

/** Props of the correlation heatmap. */
export interface CorrelationHeatmapProps {
  /** The bundle's correlation section. */
  correlation: MultiCorrelation;
}

/**
 * Renders one correlation cell's text: two decimals, or the em dash for
 * a missing cell.
 * @param value The cell correlation, null where undefined.
 * @return Cell text.
 */
function cellText(value: number | null): string {
  return value === null ? MISSING_TEXT : value.toFixed(2);
}

/**
 * Renders the diverging correlation grid, or an empty note when the run
 * carries no instruments to correlate.
 * @param props Heatmap props.
 * @return Element.
 */
export function CorrelationHeatmap({
  correlation,
}: CorrelationHeatmapProps): ReactNode {
  const grid = correlationGrid(correlation);
  if (grid.labels.length === 0) {
    return (
      <div data-testid="correlation-empty">
        <p className="j-muted">
          {translate(
            'The run carries no instruments to correlate.',
            'features-other'
          )}
        </p>
      </div>
    );
  }
  const columns = `110px repeat(${grid.labels.length}, 52px)`;
  return (
    <div className={styles.heatmapBlock}>
      <div className={styles.heatmapHead}>
        <span className="j-muted" data-testid="correlation-summary">
          {translate(
            'Average pairwise {{average}} · diversification {{score}}',
            'features-other',
            {
              average: fraction(correlation.average_pairwise, 0),
              score: fraction(correlation.diversification_score, 0),
            }
          )}
        </span>
        {grid.capped && (
          <span className="j-muted" data-testid="correlation-capped">
            {translate(
              'Showing the first {{shown}} of {{total}} instruments.',
              'features-other',
              {
                shown: grid.labels.length,
                total: grid.total,
              }
            )}
          </span>
        )}
      </div>
      <div className={styles.heatmapScroll} data-testid="correlation-scroll">
        <div
          className={styles.heatmapGrid}
          role="table"
          aria-label={translate(
            'Instrument correlation matrix',
            'features-other'
          )}
        >
          <div
            className={styles.heatmapHeadRow}
            role="row"
            style={{gridTemplateColumns: columns}}
          >
            <span className={styles.heatmapCorner} role="columnheader" />
            {grid.labels.map(label => (
              <span
                className={styles.heatmapHeadCell}
                role="columnheader"
                key={label}
                title={label}
              >
                {label}
              </span>
            ))}
          </div>
          {grid.labels.map((rowLabel, row) => (
            <div
              className={styles.heatmapRow}
              role="row"
              key={`row-${rowLabel}`}
              style={{gridTemplateColumns: columns}}
            >
              <span
                className={styles.heatmapRowLabel}
                role="rowheader"
                title={rowLabel}
              >
                {rowLabel}
              </span>
              {(grid.matrix[row] ?? []).map((value, column) => (
                <span
                  className={styles.heatmapCell}
                  role="cell"
                  key={`cell-${row}-${column}`}
                  data-testid={`correlation-cell-${rowLabel}-${grid.labels[column] ?? ''}`}
                  style={{background: correlationColor(value)}}
                >
                  {cellText(value)}
                </span>
              ))}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
