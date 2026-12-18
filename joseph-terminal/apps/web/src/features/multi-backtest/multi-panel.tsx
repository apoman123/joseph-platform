/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview The multi-backtest side panel: the launch control (script
 * bar, properties, run), the instrument picker, the progress view of
 * the active multi-run and the multi-run history list whose rows deep
 * link into the Multi Report bottom panel.
 */

'use client';
import type {ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {InstrumentPicker} from './instrument-picker';
import {MultiHistoryList} from './multi-history';
import {MultiLaunch} from './multi-launch';
import {MultiProgress} from './multi-progress';
import type {MultiStore} from './multi-store';
import styles from './multi.module.css';

/** Props of the side panel. */
export interface MultiBacktestPanelProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Feature store. */
  store: MultiStore;
}

/**
 * Renders the multi-backtest side panel.
 * @param props Context and store.
 * @return Element.
 */
export function MultiBacktestPanel({
  ctx,
  store,
}: MultiBacktestPanelProps): ReactNode {
  const state = useStore(store.state);
  return (
    <section
      className={`j-panel ${styles.panel}`}
      aria-label="Multi backtest"
      data-testid="multi-backtest.panel"
    >
      <header className="j-panel__header">
        <h2>Multi backtest</h2>
        <span className={styles.grow} />
        {ctx.clients.demo && (
          <span className="j-badge j-badge--demo">Demo</span>
        )}
      </header>
      <div className={styles.body}>
        <MultiLaunch ctx={ctx} store={store} />
        <InstrumentPicker ctx={ctx} store={store} />
        <MultiProgress ctx={ctx} store={store} />
        <MultiHistoryList ctx={ctx} />
        {state.requestedRunId !== null && (
          <p data-testid="multi-backtest.requested">
            Requested run: {state.requestedRunId}
          </p>
        )}
      </div>
    </section>
  );
}
