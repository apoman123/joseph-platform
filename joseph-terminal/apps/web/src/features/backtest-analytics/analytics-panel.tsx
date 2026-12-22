/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The backtest analytics panel (Phase Q4+Q5): loads one
 * analytics bundle through the single `AnalyticsSource` seam, validates it
 * against the frozen contract, and renders the category-grouped metrics
 * table above the four interactive charts (equity, drawdown, monthly
 * heatmap, rolling Sharpe). A load or contract failure shows an inline
 * notice instead of crashing the dock. Sources that can export the
 * tearsheet get an Export control in the header (Phase Q6).
 */

'use client';

import {translate} from '@joseph/i18n';
import {useEffect, useMemo, useState, type ReactNode} from 'react';
import {
  createMockAnalyticsSource,
  type AnalyticsRequest,
  type AnalyticsSource,
} from './data-source';
import type {AnalyticsBundle} from './contract';
import {MetricsTable} from './metrics-table';
import {DrawdownChart} from './charts/drawdown-chart';
import {EquityChart} from './charts/equity-chart';
import {HeatmapChart} from './charts/heatmap-chart';
import {RollingSharpeChart} from './charts/rolling-sharpe-chart';
import type {VisibilityController} from './visibility';
import styles from './panel.module.css';

/** Props of the analytics panel. */
export interface AnalyticsPanelProps {
  /** Persisted show/hide state for the metrics table. */
  controller: VisibilityController;
  /** Where the bundle comes from; defaults to the mock fixture source. */
  source?: AnalyticsSource;
  /** What to ask the source for. */
  request?: AnalyticsRequest;
}

/** The three states of an async bundle load. */
type LoadState =
  | {status: 'loading'}
  | {status: 'ready'; bundle: AnalyticsBundle}
  | {status: 'error'; message: string};

/**
 * Loads a bundle from the source on mount and whenever the request
 * changes.
 * @param source The data seam.
 * @param request The request handed to the source.
 * @return The current load state.
 */
function useBundle(
  source: AnalyticsSource,
  request: AnalyticsRequest
): LoadState {
  const [state, setState] = useState<LoadState>({status: 'loading'});
  useEffect(() => {
    let active = true;
    setState({status: 'loading'});
    source
      .load(request)
      .then(bundle => {
        if (active) setState({status: 'ready', bundle});
      })
      .catch((error: unknown) => {
        if (!active) return;
        const message =
          error instanceof Error
            ? error.message
            : translate('The analytics load failed.', 'features-other');
        setState({status: 'error', message});
      });
    return () => {
      active = false;
    };
  }, [source, request]);
  return state;
}

/**
 * Renders the backtest analytics panel.
 * @param props Panel props.
 * @return The panel element.
 */
export function AnalyticsPanel(props: AnalyticsPanelProps): ReactNode {
  // Stable identities: the effect in useBundle re-runs only when the source
  // or request genuinely changes, not on every render.
  const source = useMemo(
    () => props.source ?? createMockAnalyticsSource(),
    [props.source]
  );
  const request = useMemo<AnalyticsRequest>(
    () => props.request ?? {},
    [props.request]
  );
  const state = useBundle(source, request);
  const [exporting, setExporting] = useState(false);
  const [exportError, setExportError] = useState<string | null>(null);

  const meta = useMemo(
    () => (state.status === 'ready' ? state.bundle.meta : null),
    [state]
  );

  /**
   * Exports the displayed bundle as an HTML tearsheet download.
   */
  async function handleExport(): Promise<void> {
    if (state.status !== 'ready' || source.exportTearsheet === undefined) {
      return;
    }
    setExporting(true);
    setExportError(null);
    try {
      const blob = await source.exportTearsheet(state.bundle);
      const url = URL.createObjectURL(blob);
      const anchor = document.createElement('a');
      anchor.href = url;
      anchor.download = `backtest-tearsheet-${state.bundle.meta.symbol
        .replace(/[^A-Za-z0-9]+/g, '-')
        .toLowerCase()}.html`;
      anchor.click();
      URL.revokeObjectURL(url);
    } catch (error: unknown) {
      setExportError(
        error instanceof Error
          ? error.message
          : translate('The export failed.', 'features-other')
      );
    } finally {
      setExporting(false);
    }
  }

  return (
    <div className={styles.panel} data-testid="analytics-panel">
      {meta !== null && (
        <header className={styles.header}>
          <span className={styles.symbol}>{meta.symbol}</span>
          <span className={styles.strategy}>{meta.strategy_id}</span>
          <span className={styles.range}>
            {translate(
              '{{start}} → {{end}} · {{bars}} bars',
              'features-other',
              {
                start: meta.start,
                end: meta.end,
                bars: meta.bars,
              }
            )}
          </span>
          {source.exportTearsheet !== undefined && (
            <button
              type="button"
              className={styles.exportButton}
              data-testid="panel-export"
              disabled={exporting}
              onClick={() => void handleExport()}
            >
              {exporting
                ? translate('Exporting…', 'features-other')
                : translate('Export report', 'features-other')}
            </button>
          )}
        </header>
      )}
      {exportError !== null && (
        <div className={styles.notice} data-testid="panel-export-error">
          {exportError}
        </div>
      )}
      {state.status === 'loading' && (
        <div className={styles.notice} data-testid="panel-loading">
          {translate('Loading analytics…', 'features-other')}
        </div>
      )}
      {state.status === 'error' && (
        <div className={styles.notice} data-testid="panel-error">
          {state.message}
        </div>
      )}
      {state.status === 'ready' && (
        <>
          <MetricsTable bundle={state.bundle} controller={props.controller} />
          <div className={styles.charts} data-testid="panel-charts">
            <EquityChart bundle={state.bundle} />
            <DrawdownChart bundle={state.bundle} />
            <HeatmapChart bundle={state.bundle} />
            <RollingSharpeChart bundle={state.bundle} />
          </div>
        </>
      )}
    </div>
  );
}
