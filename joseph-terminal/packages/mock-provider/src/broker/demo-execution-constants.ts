/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Constants of the DEMO execution client: fee, slippage and
 * limit values, the risk policy version and the order-state and source
 * sets its checks and lifecycle use.
 */

import {
  Decimal,
  type OrderIntentRequest,
  type OrderState,
} from '@joseph/contracts';

/** Sources a human submits through the UI (engine `is_manual`). */
export const MANUAL_SOURCES: ReadonlySet<OrderIntentRequest['source']> =
  new Set<OrderIntentRequest['source']>([
    'MANUAL_TICKET',
    'CHART',
    'QUICK_TRADE',
  ]);

/** Taker fee rate as a fraction of fill notional (0.05 %): market orders. */
export const TAKER_FEE = Decimal.parse('0.0005');

/** Maker fee rate as a fraction of fill notional (0.02 %): all other fills. */
export const MAKER_FEE = Decimal.parse('0.0002');

/**
 * Market-order slippage as a fraction of the mark (0.02 %): buys fill above
 * the mark, sells below. Previews report it as `estimated_slippage_pct`.
 */
export const SLIPPAGE = Decimal.parse('0.0002');

/**
 * Notional limit, in the quote currency, of the USD paper account and of
 * unknown accounts; the other accounts use their `maxNotional`.
 */
export const MAX_NOTIONAL = Decimal.parse('1000000');

/** Lifetime of a preview token, in ms. */
export const PREVIEW_TTL_MS = 30_000;

/** Risk policy version reported in every DEMO risk decision. */
export const POLICY_VERSION = 'demo-risk-1';

/** Order states that never change again. */
export const TERMINAL: ReadonlySet<OrderState> = new Set<OrderState>([
  'FILLED',
  'CANCELED',
  'REJECTED',
  'EXPIRED',
  'FAILED',
]);
