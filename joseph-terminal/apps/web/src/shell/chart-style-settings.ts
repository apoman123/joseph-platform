/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Validation of the chart-style settings the top-bar fields
 * commit and the display feed reads: box sizes in price units, the
 * baseline level in percent and the transform counts. The limits mirror
 * the workspace contract's `ChartSettings` sections.
 */

/** Largest box size the contract accepts, in price units. */
export const MAX_STYLE_BOX_SIZE = 1_000_000_000;

/** Largest transform count the contract accepts (lines, reversal boxes). */
export const MAX_STYLE_COUNT = 100;

/**
 * Returns whether a value is a usable box size: a finite number above
 * zero and within the contract maximum.
 * @param value Candidate, e.g. a stored setting or parsed input.
 * @return True when the value may be a box size (Kagi reversal, P&F box).
 */
export function isValidStyleBoxSize(value: unknown): value is number {
  return (
    typeof value === 'number' &&
    Number.isFinite(value) &&
    value > 0 &&
    value <= MAX_STYLE_BOX_SIZE
  );
}

/**
 * Returns whether a value is a usable baseline level: a finite number in
 * percent from 0 to 100.
 * @param value Candidate, e.g. a stored setting or parsed input.
 * @return True when the value may be a baseline level.
 */
export function isValidBaselineLevel(value: unknown): value is number {
  return (
    typeof value === 'number' &&
    Number.isFinite(value) &&
    value >= 0 &&
    value <= 100
  );
}

/**
 * Returns whether a value is a usable transform count: an integer from 1
 * to the contract maximum.
 * @param value Candidate, e.g. a stored setting or parsed input.
 * @return True when the value may be a Line Break count or a P&F reversal.
 */
export function isValidStyleCount(value: unknown): value is number {
  return (
    typeof value === 'number' &&
    Number.isInteger(value) &&
    value >= 1 &&
    value <= MAX_STYLE_COUNT
  );
}
