/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Shared types of the DEMO execution client: the events it
 * publishes, its options and the internal shapes of its LIVE arming and
 * one-way position books.
 */

import type {
  AccountSummary,
  Decimal,
  Fill,
  KillSwitchState,
  Order,
  Position,
} from '@joseph/contracts';

/** Events published by the DEMO broker. */
export type DemoBrokerEvent =
  | {type: 'order.updated'; payload: Order}
  | {type: 'fill.created'; payload: Fill}
  | {type: 'position.updated'; payload: Position}
  | {type: 'risk.kill_switch'; payload: KillSwitchState}
  | {type: 'account.updated'; payload: AccountSummary};

/** Options of the DEMO broker; every field has a default. */
export interface DemoBrokerOptions {
  /** Clock in epoch milliseconds (UTC); defaults to `Date.now`. */
  now?: () => number;
  /**
   * Runs a task after a delay in milliseconds; defaults to `setTimeout`.
   * Every simulated latency (acknowledgement, fills, cancels) goes through
   * it, so tests can step an order's lifecycle by hand.
   */
  schedule?: (task: () => void, delayMs: number) => void;
  /**
   * Reference mark per instrument id, a decimal string in the quote
   * currency, or null when there is none; defaults to `DEMO_MARKS`. It is
   * read whenever a price is needed and never cached.
   */
  markPrice?: (instrumentId: string) => string | null;
  /** Delay before the simulated venue acknowledges an order, in ms (250). */
  ackDelayMs?: number;
  /** Delay before each part of a marketable fill, in ms (600). */
  fillDelayMs?: number;
  /**
   * Delay in ms after which a resting primary order fills in full at its own
   * limit (or trigger) price as maker. Null, the default, leaves resting
   * orders working until amended or canceled.
   */
  restingFillDelayMs?: number | null;
  /**
   * Whether the first fill of a marketable order takes half its quantity
   * (floored to the lot size), to exercise `PARTIALLY_FILLED`; default true.
   */
  partialFills?: boolean;
  /**
   * Starting equity of the USD paper account (`DEMO_ACCOUNT_ID`), a decimal
   * string in USD; default `'100000'`.
   */
  startingEquity?: string;
  /**
   * Adds the simulated IBKR live account (`DEMO_LIVE_REHEARSAL_ACCOUNT`)
   * that offers LIVE, to rehearse server-side arming. Off by default: no
   * DEMO account offers LIVE.
   */
  liveRehearsal?: boolean;
}

/** Server-side LIVE arming of one DEMO account. */
export interface LiveArming {
  /** Grant time, epoch milliseconds (UTC). */
  grantedAtMs: number;
  /** Expiry time, epoch milliseconds (UTC). */
  expiresAtMs: number;
}

/**
 * Internal one-way netted position of one instrument. The DEMO broker keeps
 * one book per instrument id, owned by the account that opened it from flat.
 */
export interface PositionBook {
  /** Account holding the position; reassigned when the book reopens. */
  accountId: string;
  /** Signed quantity in base units (positive = long, negative = short). */
  qty: Decimal;
  /** Average entry price in the quote currency; zero while flat. */
  entry: Decimal;
  /** Realized profit and loss (PnL) in the quote currency, before fees. */
  realized: Decimal;
}
