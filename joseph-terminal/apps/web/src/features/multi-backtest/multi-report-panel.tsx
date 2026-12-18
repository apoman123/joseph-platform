/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Bottom-panel placeholder of the multi-backtest feature:
 * the Summary and per-symbol report views over the aggregate bundle arrive
 * with the full feature; the shell already carries the deep-linked run id.
 */

'use client';
import type {ReactNode} from 'react';
import {useStore} from '../../shell/react-bindings';
import type {MultiStore} from './multi-store';

/** Props of the bottom-panel placeholder. */
export interface MultiReportPanelProps {
  /** Feature store. */
  store: MultiStore;
}

/**
 * Renders the multi-backtest bottom-panel placeholder.
 * @param props Panel props.
 * @return Element.
 */
export function MultiReportPanel({store}: MultiReportPanelProps): ReactNode {
  const state = useStore(store.state);
  return (
    <div data-testid="multi-report.panel">
      <h2>Multi Report</h2>
      {state.requestedRunId === null ? (
        <p>Open a multi-run to read its pooled aggregate report.</p>
      ) : (
        <p data-testid="multi-report.requested">
          Aggregate report for {state.requestedRunId}.
        </p>
      )}
    </div>
  );
}