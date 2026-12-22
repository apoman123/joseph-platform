/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The Strategy Report's benchmark comparison, the Joseph
 * extension beyond TradingView: a run may name a benchmark symbol whose
 * closes the engine aligns with the run's bars, and the report then
 * carries the comparison equity (the benchmark normalized to the initial
 * capital) plus the alpha, the beta and the information ratio of the two
 * return populations. This chart tiles those analytics and overlays the
 * strategy's equity on the benchmark's.
 */

'use client';
import type {BacktestReport} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import type {ReactNode} from 'react';
import {formatPercent, formatPlain} from './report-model';
import styles from './report.module.css';

/** Comparison chart size in viewBox units. */
const WIDTH = 600;
const HEIGHT = 160;

/** Props of the benchmark comparison panel. */
export interface BenchmarkProps {
  /** The report the analytics and the chart read. */
  report: BacktestReport;
}

/**
 * Builds an SVG polyline points attribute from equity values by bar.
 * @param values Equity values, oldest first.
 * @param min Lowest value of both series.
 * @param span Highest minus lowest value of both series.
 * @return Points attribute.
 */
function points(values: readonly number[], min: number, span: number): string {
  const step = values.length > 1 ? WIDTH / (values.length - 1) : 0;
  return values
    .map(
      (value, i) =>
        `${(i * step).toFixed(2)},${(HEIGHT - ((value - min) / span) * HEIGHT).toFixed(2)}`
    )
    .join(' ');
}

/**
 * Renders the benchmark comparison: the alpha, beta and information
 * ratio tiles and the strategy equity overlaid on the benchmark's. A
 * muted note renders when the run names no benchmark.
 * @param props The report.
 * @return Element.
 */
export function BenchmarkChart({report}: BenchmarkProps): ReactNode {
  const bench = report.benchmark;
  if (!bench) {
    return (
      <p className="j-muted" data-testid="benchmark-empty">
        {translate('The run names no benchmark symbol.', 'features-other')}
      </p>
    );
  }
  const strategy = report.equity.map(point => point.equity);
  const benchmark = bench.equity.map(point => point.equity);
  const values = [...strategy, ...benchmark];
  const min = Math.min(...values);
  const max = Math.max(...values);
  const span = max - min || 1;
  return (
    <div data-testid="benchmark">
      <div className={styles.headline} data-testid="benchmark-tiles">
        <div
          className={styles.tile}
          title={translate(
            'The benchmark symbol the run compares against',
            'features-other'
          )}
        >
          <span className="j-label">
            {translate('Benchmark', 'features-other')}
          </span>
          <strong>{bench.instrument}</strong>
        </div>
        <div
          className={styles.tile}
          title={translate(
            "Alpha: the strategy's mean return minus beta times the benchmark's, per bar",
            'features-other'
          )}
        >
          <span className="j-label">
            {translate('Alpha', 'features-other')}
          </span>
          <strong className="j-tabular">
            {bench.alpha === null ? '—' : formatPercent(bench.alpha * 100)}
          </strong>
          <span className={styles.sub}>
            {translate('Mean return excess, per bar', 'features-other')}
          </span>
        </div>
        <div
          className={styles.tile}
          title={translate(
            "Beta: the covariance of the two return series over the benchmark's variance",
            'features-other'
          )}
        >
          <span className="j-label">{translate('Beta', 'features-other')}</span>
          <strong className="j-tabular">
            {bench.beta === null ? '—' : formatPlain(bench.beta, 2)}
          </strong>
          <span className={styles.sub}>
            {translate('Sensitivity to the benchmark', 'features-other')}
          </span>
        </div>
        <div
          className={styles.tile}
          title={translate(
            "Information ratio: the mean of the two return series' differences over their spread",
            'features-other'
          )}
        >
          <span className="j-label">
            {translate('Information ratio', 'features-other')}
          </span>
          <strong className="j-tabular">
            {bench.information_ratio === null
              ? '—'
              : formatPlain(bench.information_ratio, 2)}
          </strong>
          <span className={styles.sub}>
            {translate('Excess return over spread', 'features-other')}
          </span>
        </div>
      </div>
      <svg
        viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
        className={styles.comparisonSvg}
        role="img"
        aria-label={translate(
          'Strategy equity versus {{instrument}}',
          'features-other',
          {
            instrument: bench.instrument,
          }
        )}
        preserveAspectRatio="none"
      >
        <polyline
          className={styles.comparisonBenchmark}
          points={points(benchmark, min, span)}
          fill="none"
        />
        <polyline
          className={styles.comparisonStrategy}
          points={points(strategy, min, span)}
          fill="none"
        />
      </svg>
      <div className={styles.legend}>
        <span className={styles.swatchLegend}>
          <span
            className={`${styles.swatch} ${styles.swatchStrategy}`}
            aria-hidden="true"
          />
          {translate('Strategy equity', 'features-other')}
        </span>
        <span className={styles.swatchLegend}>
          <span
            className={`${styles.swatch} ${styles.swatchBenchmark}`}
            aria-hidden="true"
          />
          {bench.instrument}
        </span>
      </div>
    </div>
  );
}
