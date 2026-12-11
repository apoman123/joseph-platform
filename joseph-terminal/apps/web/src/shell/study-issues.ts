/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Why chart studies failed, by `<chart id>:<study id>`: the
 * run's error message and, for a script error, where in the source it
 * happened. Study runs write it; the legend and the Pine Logs panel read
 * it. Runtime-local and never persisted.
 */

import type {ScriptDiagnostic} from '@joseph/contracts';
import {createStore, type WritableStore} from '@joseph/feature-registry';
import type {TerminalRuntime} from '../composition/runtime';

/** One failed study run. */
export interface StudyIssue {
  /** Chart id. */
  chartId: string;
  /** Study id. */
  studyId: string;
  /** Error message. */
  message: string;
  /** Where in the script it failed (runtime errors carry one). */
  diagnostics: readonly ScriptDiagnostic[];
  /** When the run failed (UTC ms). */
  atMs: number;
}

/** Issues per runtime, so separate windows and accounts stay apart. */
const stores = new WeakMap<
  TerminalRuntime,
  WritableStore<Readonly<Record<string, StudyIssue>>>
>();

/**
 * Returns the failed study runs of a runtime.
 * @param runtime Terminal runtime.
 * @return Issues by `<chart id>:<study id>`.
 */
export function studyIssues(
  runtime: TerminalRuntime
): WritableStore<Readonly<Record<string, StudyIssue>>> {
  let store = stores.get(runtime);
  if (!store) {
    store = createStore<Readonly<Record<string, StudyIssue>>>({});
    stores.set(runtime, store);
  }
  return store;
}

/**
 * Returns whether a failure is a script runtime error (Pine's
 * `PineRuntimeError`) rather than a request or data failure.
 * @param issue Failure.
 * @return True for an error raised while the script ran.
 */
export function isRuntimeError(issue: StudyIssue): boolean {
  return issue.diagnostics.some(item => item.code === 'PineRuntimeError');
}
