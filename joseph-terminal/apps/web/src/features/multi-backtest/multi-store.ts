/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview State of the multi-backtest feature shell: the multi-run
 * a deep link asked the Multi Report panel to open. The instrument
 * picker, launch controls, progress view, history list and the full
 * report views extend this store in later phases.
 */

import {
  createStore,
  type ReadableStore,
  type WritableStore,
} from '@joseph/feature-registry';

/** Observable state of the feature shell. */
export interface MultiStoreState {
  /** Multi-run id the shell was asked to report on, or null. */
  requestedRunId: string | null;
}

/** The feature shell's store: observable state plus its mutators. */
export interface MultiStore {
  /** Observable state. */
  readonly state: ReadableStore<MultiStoreState>;
  /** Records the run a `multi-backtest.openReport` deep link asked for. */
  openRun(runId: string): void;
}

/**
 * Creates the feature shell's store.
 * @return The store.
 */
export function createMultiStore(): MultiStore {
  const state: WritableStore<MultiStoreState> = createStore<MultiStoreState>({
    requestedRunId: null,
  });
  return {
    state,
    openRun(runId: string): void {
      state.update(current => ({...current, requestedRunId: runId}));
    },
  };
}