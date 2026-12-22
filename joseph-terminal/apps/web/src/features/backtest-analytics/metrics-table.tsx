/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Category-grouped metrics table of the backtest analytics
 * panel (Phase Q4): every contract metric in its category section with a
 * per-metric show/hide toggle and a per-category toggle. Values render
 * through the contract formats, green/red by the `higher_better`
 * direction and a grey dash when null. Hidden metrics leave the table and
 * collect in a restore strip under their category, so every toggle is
 * reversible; visibility lives in the persisted `VisibilityController`.
 */

'use client';

import {translate} from '@joseph/i18n';
import {useMemo, type ReactNode} from 'react';
import {useStore} from '../../shell/react-bindings';
import type {AnalyticsBundle, AnalyticsMetric} from './contract';
import {formatMetricValue, metricTone} from './format';
import {DEFAULT_VISIBLE_METRICS, type VisibilityController} from './visibility';
import styles from './metrics.module.css';

/** One row of the table: a metric key plus its contract record. */
interface MetricRow {
  key: string;
  metric: AnalyticsMetric;
}

/** Props of the metrics table. */
export interface MetricsTableProps {
  /** The validated bundle whose metrics render. */
  bundle: AnalyticsBundle;
  /** Persisted visibility state and toggles. */
  controller: VisibilityController;
}

/**
 * Returns the metric rows of one category, sorted by metric key for a
 * stable display order.
 * @param bundle The bundle.
 * @param categoryKey The category whose metrics are collected.
 * @return The rows.
 */
function rowsOfCategory(
  bundle: AnalyticsBundle,
  categoryKey: string
): MetricRow[] {
  const rows: MetricRow[] = [];
  for (const [key, metric] of Object.entries(bundle.metrics)) {
    if (metric.category === categoryKey) rows.push({key, metric});
  }
  rows.sort((a, b) => a.key.localeCompare(b.key));
  return rows;
}

/**
 * Renders the category-grouped metrics table.
 *
 * Each category is a section whose header toggle shows or hides the whole
 * group; each visible row carries its own show checkbox. A hidden metric
 * leaves the table and appears as a restore chip in the strip under its
 * category, so no selection is ever a dead end.
 * @param props Table props.
 * @return The table element.
 */
export function MetricsTable(props: MetricsTableProps): ReactNode {
  const {bundle, controller} = props;
  // Subscribe so every toggle re-renders; the settings value doubles as
  // the memo dependency that keeps the summary fresh.
  const settings = useStore(controller.store);

  const categories = useMemo(
    () => [...bundle.categories].sort((a, b) => a.order - b.order),
    [bundle.categories]
  );

  const summary = useMemo(() => {
    let visible = 0;
    let total = 0;
    for (const category of categories) {
      for (const row of rowsOfCategory(bundle, category.key)) {
        total += 1;
        if (
          settings.metricOverrides[row.key] ??
          DEFAULT_VISIBLE_METRICS.has(row.key)
        ) {
          visible += 1;
        }
      }
    }
    return {visible, total};
  }, [bundle, categories, settings]);

  return (
    <div className={styles.table} data-testid="metrics-table">
      <div className={styles.summary}>
        <span data-testid="metrics-summary">
          {translate(
            'Showing {{visible}} of {{total}} metrics',
            'features-other',
            {
              visible: summary.visible,
              total: summary.total,
            }
          )}
        </span>
        <button
          type="button"
          className="j-btn j-btn--ghost j-btn--sm"
          data-testid="visibility-reset"
          onClick={() => void controller.reset()}
        >
          {translate('Reset', 'features-other')}
        </button>
      </div>
      {categories.map(category => {
        const rows = rowsOfCategory(bundle, category.key);
        const categoryVisible = controller.isCategoryVisible(category.key);
        const shownRows = rows.filter(row =>
          controller.isMetricVisible(row.key)
        );
        const hiddenRows = rows.filter(
          row => !controller.isMetricVisible(row.key)
        );
        return (
          <section
            key={category.key}
            className={styles.category}
            data-testid={`category-${category.key}`}
            data-category-visible={categoryVisible ? 'true' : 'false'}
          >
            <header className={styles.categoryHeader}>
              <button
                type="button"
                className={styles.categoryToggle}
                aria-expanded={categoryVisible}
                data-testid={`category-toggle-${category.key}`}
                onClick={() => void controller.toggleCategory(category.key)}
              >
                <span aria-hidden="true">{categoryVisible ? '▾' : '▸'}</span>
                <span className={styles.categoryLabel}>{category.label}</span>
                <span className={styles.categoryCount}>
                  {categoryVisible
                    ? `${shownRows.length}/${rows.length}`
                    : translate('hidden', 'features-other')}
                </span>
              </button>
            </header>
            {categoryVisible && rows.length === 0 && (
              <p className={styles.emptyCategory}>
                {translate(
                  'No metrics in this category for this run.',
                  'features-other'
                )}
              </p>
            )}
            {categoryVisible && rows.length > 0 && (
              <>
                <table className="j-table">
                  <thead>
                    <tr>
                      <th scope="col">
                        {translate('Metric', 'features-other')}
                      </th>
                      <th scope="col" className="j-num">
                        {translate('Value', 'features-other')}
                      </th>
                      <th scope="col" className={styles.actionsColumn}>
                        <span className="j-label">
                          {translate('Show', 'features-other')}
                        </span>
                      </th>
                    </tr>
                  </thead>
                  <tbody>
                    {shownRows.map(({key, metric}) => (
                      <tr key={key} data-testid={`metric-row-${key}`}>
                        <th scope="row" title={metric.description}>
                          {metric.label}
                          <span className={styles.metricKey}>{key}</span>
                        </th>
                        <td
                          className={`j-num j-tabular ${metricTone(
                            metric.value,
                            metric.higher_better
                          )}`}
                          data-testid={`metric-value-${key}`}
                        >
                          {formatMetricValue(
                            metric.value,
                            metric.fmt,
                            bundle.meta.currency
                          )}
                        </td>
                        <td className={styles.actionsColumn}>
                          <label className={styles.showToggle}>
                            <input
                              type="checkbox"
                              checked
                              aria-label={translate(
                                'Hide {{label}}',
                                'features-other',
                                {
                                  label: metric.label,
                                }
                              )}
                              data-testid={`metric-toggle-${key}`}
                              onChange={() => void controller.toggleMetric(key)}
                            />
                          </label>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
                {hiddenRows.length > 0 && (
                  <div
                    className={styles.hiddenStrip}
                    data-testid={`hidden-strip-${category.key}`}
                  >
                    <span className={styles.hiddenLabel}>
                      {translate('Hidden ({{count}}):', 'features-other', {
                        count: hiddenRows.length,
                      })}
                    </span>
                    {hiddenRows.map(({key, metric}) => (
                      <button
                        key={key}
                        type="button"
                        className={styles.restoreChip}
                        title={metric.description}
                        data-testid={`metric-restore-${key}`}
                        onClick={() => void controller.toggleMetric(key)}
                      >
                        {metric.label}
                      </button>
                    ))}
                  </div>
                )}
              </>
            )}
          </section>
        );
      })}
    </div>
  );
}
