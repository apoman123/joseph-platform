/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Pure presentation helpers of the order ticket: the
 * order type buttons, the risk-check badge classes and the grouped
 * share count. No React, no state — just deterministic formatting.
 */

import {formatFixed} from '@joseph/chart-trading';
import type {Decimal, OrderType, RiskCheckResult} from '@joseph/contracts';

/** Order type buttons; the ticket shows the types the account offers. */
export const TYPE_OPTIONS: ReadonlyArray<{type: OrderType; label: string}> = [
  {type: 'market', label: 'Market'},
  {type: 'limit', label: 'Limit'},
  {type: 'stop_market', label: 'Stop'},
  {type: 'stop_limit', label: 'Stop limit'},
];

/**
 * Returns the badge classes for a risk check outcome.
 * @param outcome Check outcome.
 * @return `j-badge` plus its modifier: live for a pass, stale for a failure,
 *     sodium for a warning or unknown, muted for a skip.
 */
export function outcomeClass(outcome: RiskCheckResult['outcome']): string {
  return {
    PASS: 'j-badge j-badge--live',
    FAIL: 'j-badge j-badge--stale',
    WARN: 'j-badge j-badge--sodium',
    SKIP: 'j-badge j-badge--muted',
    UNKNOWN: 'j-badge j-badge--sodium',
  }[outcome];
}

/**
 * Formats a whole share count with thousands separators.
 * @param shares Share count.
 * @return Text such as `1,000`.
 */
export function groupedShares(shares: Decimal): string {
  return formatFixed(shares.toString(), 0);
}
