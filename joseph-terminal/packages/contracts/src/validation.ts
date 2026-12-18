/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/** @fileoverview Runtime contract validation for untrusted automation documents. */

import {
  workspaceValid,
  drawingValid,
  strategyReportValid,
  multiBundleValid,
} from './generated/validators.cjs';
import type {
  WorkspaceDocument,
  DrawingDocument,
  StrategyReportOutput,
  MultiBundle,
} from './generated/contracts';

/**
 * Validates an entire workspace before automated replacement.
 * @param value Untrusted JSON document, including enum and range values.
 * @return True only for a complete canonical workspace document.
 */
export function isWorkspaceContract(
  value: unknown
): value is WorkspaceDocument {
  return workspaceValid(value);
}

/**
 * Validates drawing structure, anchors, styling and lifecycle fields.
 * @param value Untrusted JSON drawing document.
 * @return True only for a canonical drawing document.
 */
export function isDrawingContract(value: unknown): value is DrawingDocument {
  return drawingValid(value);
}

/**
 * Validates a strategy run's Strategy Report (`ScriptResult.strategy`, also
 * in a Pine result's `pine.strategy`).
 * @param value Untrusted JSON value from a run result.
 * @return True only for a complete report with its fills and waiting
 *     orders.
 */
export function isStrategyReport(
  value: unknown
): value is StrategyReportOutput {
  return strategyReportValid(value);
}

/**
 * Validates one multi-run's aggregate report bundle (the frozen
 * `backtest-multi` JSON contract): all twelve sections, every
 * non-finite metric as null.
 * @param value Untrusted JSON value from a multi-run's `aggregate`.
 * @return True only for a complete bundle.
 */
export function isMultiBundle(value: unknown): value is MultiBundle {
  return multiBundleValid(value);
}
