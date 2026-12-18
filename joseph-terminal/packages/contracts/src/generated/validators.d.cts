/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * Validates a canonical workspace using precompiled JSON Schema rules.
 * @param value Untrusted JSON value.
 * @return Whether every required workspace field and constraint is valid.
 */
export function workspaceValid(value: unknown): boolean;

/**
 * Validates a canonical drawing using precompiled JSON Schema rules.
 * @param value Untrusted JSON value.
 * @return Whether every required drawing field and constraint is valid.
 */
export function drawingValid(value: unknown): boolean;

/**
 * Validates a strategy run's Strategy Report (`StrategyReportOutput`) using
 * precompiled JSON Schema rules.
 * @param value Untrusted JSON value.
 * @return Whether the report, its fills and its waiting orders are valid.
 */
export function strategyReportValid(value: unknown): boolean;

/**
 * Validates one multi-run's aggregate report bundle (`MultiBundle`)
 * using precompiled JSON Schema rules.
 * @param value Untrusted JSON value.
 * @return Whether all twelve sections and their constraints are valid.
 */
export function multiBundleValid(value: unknown): boolean;
