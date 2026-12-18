/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Side-panel placeholder of the multi-backtest feature: the
 * instrument picker, launch controls, progress view and history list
 * arrive with the full feature; the shell already carries the deep-linked
 * run id.
 */

'use client';
import type {ReactNode} from 'react';
import {useStore} from '../../shell/react-bindings';
import type {MultiStore} from './multi-store';

/** Props of the side-panel placeholder. */
export interface MultiBacktestPanelProps {
  /** Feature store. */
  store: MultiStore;
}

/**
 * Renders the multi-backtest side-panel placeholder.
 * @param props Panel props.
 * @return Element.
 */
export function MultiBacktestPanel({
  store,
}: MultiBacktestPanelProps): ReactNode {
  const state = useStore(store.state);
  return (
    <div data-testid="multi-backtest.panel">
      <h2>Multi backtest</h2>
      <p>
        Select instruments, launch a multi-run and follow its progress here.
      </p>
      {state.requestedRunId === null ? null : (
        <p data-testid="multi-backtest.requested">
          Requested run: {state.requestedRunId}
        </p>
      )}
    </div>
  );
}