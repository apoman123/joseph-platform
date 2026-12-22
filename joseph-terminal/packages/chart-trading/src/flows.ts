/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Chart context menu, cancel/close/reverse and kill-switch
 * request models.
 *
 * Nothing here sends anything: a menu item only prefills the order ticket,
 * and each plan holds a request body plus the plain-language summary the
 * host shows before it sends the request.
 * Close is always reduce-only and can never flip a position. Reverse is two
 * explicit, separately confirmed steps (close → confirmed flat → open)
 * because no venue atomicity is assumed.
 */

import {
  Decimal,
  type ClosePositionRequest,
  type KillSwitchRequest,
  type KillSwitchScope,
  type Order,
  type OrderSide,
  type OrderType,
  type Position,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {formatStep} from './format';
import {defaultTicketInputs, type TicketInputs} from './intent-builder';
import {isOpenOrder} from './overlays';

/** One entry of the chart trading context menu. */
export interface ContextMenuItem {
  /** Stable id, e.g. `buy-limit`. */
  id: string;
  /** Menu label, e.g. `Buy limit at 94,980.0`. */
  label: string;
  /** Order side. */
  side: OrderSide;
  /** Order type. */
  orderType: Extract<OrderType, 'limit' | 'stop_market'>;
  /** Tick-rounded price as a decimal string. */
  price: string;
  /** Optional hint, e.g. that a limit would fill immediately. */
  hint: string | null;
}

/**
 * Builds the context menu for a right-click at a chart price.
 * @param price Price under the pointer, a float from the chart's price scale.
 * @param tickSize Instrument tick size.
 * @param mark Current mark price used for the hints, or null when unknown.
 * @return Buy/sell limit and stop items, or none when the price is not a
 *     positive finite number.
 */
export function buildContextMenu(
  price: number,
  tickSize: string,
  mark: Decimal | null
): ContextMenuItem[] {
  if (!Number.isFinite(price) || price <= 0) return [];
  // The pointer price is a float from screen coordinates. It becomes an
  // exact Decimal once, rounded to the tick, so every later step is exact.
  const rounded = Decimal.fromNumber(price).roundToStep(
    Decimal.parse(tickSize)
  );
  const text = rounded.toString();
  const shown = formatStep(text, tickSize);
  const above = mark ? rounded.cmp(mark) > 0 : null;
  const hint = (
    side: OrderSide,
    type: 'limit' | 'stop_market'
  ): string | null => {
    if (above === null) return null;
    if (type === 'limit') {
      if (side === 'buy' && above) {
        return translate(
          'Above the mark: fills immediately as a taker.',
          'packages'
        );
      }
      if (side === 'sell' && !above) {
        return translate(
          'Below the mark: fills immediately as a taker.',
          'packages'
        );
      }
    } else {
      if (side === 'buy' && !above) {
        return translate(
          'Below the mark: would trigger immediately.',
          'packages'
        );
      }
      if (side === 'sell' && above) {
        return translate(
          'Above the mark: would trigger immediately.',
          'packages'
        );
      }
    }
    return null;
  };
  return [
    {
      id: 'buy-limit',
      label: translate('Buy limit at {{price}}', 'packages', {price: shown}),
      side: 'buy',
      orderType: 'limit',
      price: text,
      hint: hint('buy', 'limit'),
    },
    {
      id: 'sell-limit',
      label: translate('Sell limit at {{price}}', 'packages', {price: shown}),
      side: 'sell',
      orderType: 'limit',
      price: text,
      hint: hint('sell', 'limit'),
    },
    {
      id: 'buy-stop',
      label: translate('Buy stop at {{price}}', 'packages', {price: shown}),
      side: 'buy',
      orderType: 'stop_market',
      price: text,
      hint: hint('buy', 'stop_market'),
    },
    {
      id: 'sell-stop',
      label: translate('Sell stop at {{price}}', 'packages', {price: shown}),
      side: 'sell',
      orderType: 'stop_market',
      price: text,
      hint: hint('sell', 'stop_market'),
    },
  ];
}

/**
 * Converts a context-menu item into ticket inputs; the user still previews
 * and confirms the order in the ticket.
 * @param item Selected item.
 * @param base Current ticket inputs (account, mode, quantity are kept).
 * @return Prefilled ticket inputs with `CHART` as the source.
 */
export function ticketFromMenuItem(
  item: ContextMenuItem,
  base: TicketInputs
): TicketInputs {
  return {
    ...base,
    side: item.side,
    orderType: item.orderType,
    limitPrice: item.orderType === 'limit' ? item.price : '',
    triggerPrice: item.orderType === 'stop_market' ? item.price : '',
    source: 'CHART',
  };
}

/** Whether an order can be canceled from the UI, and why not. */
export interface CancelGuard {
  /** Whether a cancel request is permitted. */
  allowed: boolean;
  /** Explanation when not permitted, else null. */
  reason: string | null;
}

/**
 * Decides whether the UI may request cancellation of an order.
 * @param order Order.
 * @return Allowed only for orders the venue has acknowledged and that are
 *     neither final, reconciling nor already being canceled.
 */
export function cancelGuard(order: Order): CancelGuard {
  if (!isOpenOrder(order)) {
    return {
      allowed: false,
      reason: translate('The order is already final.', 'packages'),
    };
  }
  if (order.state === 'UNKNOWN_RECONCILING') {
    return {
      allowed: false,
      reason: translate(
        'The venue has not confirmed this order yet. Joseph is reconciling by client order id; cancel becomes available once the real state is known. It has not been canceled.',
        'packages'
      ),
    };
  }
  if (order.state === 'CANCEL_PENDING') {
    return {
      allowed: false,
      reason: translate(
        'A cancel request is already pending at the venue.',
        'packages'
      ),
    };
  }
  if (
    order.state === 'SUBMITTING' ||
    order.state === 'RESERVED' ||
    order.state === 'VALIDATED'
  ) {
    return {
      allowed: false,
      reason: translate(
        'Wait for the venue to acknowledge the order before canceling.',
        'packages'
      ),
    };
  }
  return {allowed: true, reason: null};
}

/** A validated close request plus its plain-language summary. */
export interface ClosePlan {
  /** Contract request; it carries the fraction, not a quantity. */
  request: ClosePositionRequest;
  /**
   * Expected quantity to close: position quantity × fraction, floored to the
   * lot. The engine computes the binding quantity from the fraction.
   */
  quantity: Decimal;
  /** Summary such as `Close 50% of long 0.020 BTC with a reduce-only market sell`. */
  summary: string;
}

/**
 * Builds a reduce-only close request for part or all of a position.
 * @param position Position to close.
 * @param fraction Fraction in (0, 1] as a decimal string.
 * @param orderType Market or limit.
 * @param lotSize Lot size the expected quantity is floored to.
 * @param base Base asset symbol for the summary.
 * @param limitPrice Limit price as a decimal string; required for limit
 *     closes and ignored for market closes.
 * @return Plan, or an error message.
 */
export function planClose(
  position: Position,
  fraction: string,
  orderType: 'market' | 'limit',
  lotSize: string,
  base: string,
  limitPrice: string | null = null
): ClosePlan | {error: string} {
  if (position.side === 'flat') {
    return {
      error: translate('There is no open position to close.', 'packages'),
    };
  }
  if (!Decimal.isValid(fraction)) {
    return {
      error: translate('Choose how much of the position to close.', 'packages'),
    };
  }
  const part = Decimal.parse(fraction);
  if (part.isZero() || part.isNegative() || part.cmp(Decimal.parse('1')) > 0) {
    return {
      error: translate(
        'The close fraction must be between 0 and 100%.',
        'packages'
      ),
    };
  }
  const quantity = Decimal.parse(position.quantity_base)
    .mul(part)
    .floorToStep(Decimal.parse(lotSize));
  if (quantity.isZero()) {
    return {
      error: translate(
        'That fraction is smaller than one lot ({{lot}}).',
        'packages',
        {
          lot: lotSize,
        }
      ),
    };
  }
  if (orderType === 'limit' && (!limitPrice || !Decimal.isValid(limitPrice))) {
    return {
      error: translate('Enter a limit price for a limit close.', 'packages'),
    };
  }
  const pct = part.mul(Decimal.parse('100')).toFixed(0);
  const side = position.side === 'long' ? 'sell' : 'buy';
  return {
    request: {
      fraction: part.toString(),
      order_type: orderType,
      limit_price: orderType === 'limit' ? limitPrice : null,
      preview_token: null,
    },
    quantity,
    summary: translate(
      'Close {{pct}}% of {{positionSide}} {{quantity}} {{base}} with a reduce-only {{orderType}} {{closingSide}}',
      'packages',
      {
        pct,
        positionSide: position.side,
        quantity: formatStep(position.quantity_base, lotSize),
        base,
        orderType,
        closingSide: side,
      }
    ),
  };
}

/** Reverse flow step. */
export type ReverseStep =
  'CLOSE' | 'AWAITING_FLAT' | 'OPEN' | 'DONE' | 'ABORTED';

/** Two-step reverse plan state. */
export interface ReversePlan {
  /** Position being reversed. */
  positionId: string;
  /** Instrument id. */
  instrumentId: string;
  /** Original side. */
  fromSide: 'long' | 'short';
  /** Quantity to reopen on the opposite side, as a decimal string. */
  quantity: string;
  /** Current step. */
  step: ReverseStep;
  /** Explanation shown to the user. */
  message: string;
}

/**
 * Starts a reverse plan. Nothing is sent until each step is confirmed.
 * @param position Position to reverse.
 * @return Plan at step CLOSE, or an error for a flat position.
 */
export function startReverse(
  position: Position
): ReversePlan | {error: string} {
  if (position.side === 'flat') {
    return {error: translate('There is no position to reverse.', 'packages')};
  }
  return {
    positionId: position.position_id,
    instrumentId: position.instrument_id,
    fromSide: position.side,
    quantity: position.quantity_base,
    step: 'CLOSE',
    message: translate(
      'Step 1 of 2: close the current position with a reduce-only order.',
      'packages'
    ),
  };
}

/**
 * Advances the reverse plan after the close was submitted.
 * @param plan Plan at step CLOSE.
 * @return Plan awaiting a confirmed flat position; other steps unchanged.
 */
export function reverseCloseSubmitted(plan: ReversePlan): ReversePlan {
  if (plan.step !== 'CLOSE') return plan;
  return {
    ...plan,
    step: 'AWAITING_FLAT',
    message: translate(
      'Waiting for the venue to confirm the position is flat.',
      'packages'
    ),
  };
}

/**
 * Advances the reverse plan when a position update arrives.
 * @param plan Plan.
 * @param position Latest position for the instrument, or null if none.
 * @return Plan at OPEN once flat is confirmed; unchanged otherwise.
 */
export function reversePositionUpdated(
  plan: ReversePlan,
  position: Position | null
): ReversePlan {
  if (plan.step !== 'AWAITING_FLAT') return plan;
  const flat =
    position === null ||
    position.side === 'flat' ||
    Decimal.parse(position.quantity_base).isZero();
  if (!flat) return plan;
  return {
    ...plan,
    step: 'OPEN',
    message: translate(
      'Step 2 of 2: the position is flat. Preview and confirm the opposite order.',
      'packages'
    ),
  };
}

/**
 * Builds ticket inputs for the opening step of a reverse; the user previews
 * and confirms them in the ticket.
 * @param plan Plan at step OPEN.
 * @param accountId Account the opening order uses.
 * @return Ticket inputs for a market order on the opposite side.
 */
export function reverseOpenTicket(
  plan: ReversePlan,
  accountId: string
): TicketInputs {
  return {
    ...defaultTicketInputs(plan.instrumentId, accountId),
    side: plan.fromSide === 'long' ? 'sell' : 'buy',
    orderType: 'market',
    quantity: plan.quantity,
  };
}

/** Kill-switch form values. */
export interface KillSwitchForm {
  /** Scope of the switch. */
  scope: KillSwitchScope;
  /** Account or strategy id for scoped switches. */
  targetId: string | null;
  /** Engage (true) or release (false). */
  engage: boolean;
  /** Also cancel open orders (separate explicit choice). */
  cancelOpenOrders: boolean;
  /** Also flatten positions with reduce-only market orders. */
  flattenPositions: boolean;
  /** Reason recorded in the audit log. */
  reason: string;
}

/** Validated kill-switch request plus the exact consequences. */
export interface KillSwitchPlan {
  /** Contract request. */
  request: KillSwitchRequest;
  /** Bullet list describing exactly what will happen. */
  consequences: string[];
}

/**
 * Validates a kill-switch form and lists what it will do.
 * @param form Form values.
 * @return Plan, or an error message when the reason or target is missing.
 */
export function planKillSwitch(
  form: KillSwitchForm
): KillSwitchPlan | {error: string} {
  const reason = form.reason.trim();
  if (!reason) {
    return {
      error: translate(
        'Enter a reason; it is recorded in the audit log.',
        'packages'
      ),
    };
  }
  if (form.scope !== 'GLOBAL' && !form.targetId) {
    return {
      error: translate(
        'Choose the {{scope}} this switch applies to.',
        'packages',
        {
          scope: form.scope.toLowerCase(),
        }
      ),
    };
  }
  const target =
    form.scope === 'GLOBAL'
      ? translate('all accounts and strategies', 'packages')
      : `${form.scope.toLowerCase()} ${form.targetId ?? ''}`;
  const consequences: string[] = [];
  if (form.engage) {
    consequences.push(
      translate('New opening orders are blocked for {{target}}.', 'packages', {
        target,
      })
    );
    consequences.push(
      translate(
        'Risk-reducing orders (reduce-only closes) stay allowed.',
        'packages'
      )
    );
    consequences.push(
      form.cancelOpenOrders
        ? translate('Open orders will be canceled.', 'packages')
        : translate('Open orders stay working.', 'packages')
    );
    consequences.push(
      form.flattenPositions
        ? translate(
            'Positions will be closed with reduce-only market orders.',
            'packages'
          )
        : translate('Positions stay open.', 'packages')
    );
  } else {
    consequences.push(
      translate(
        'New opening orders are allowed again for {{target}}.',
        'packages',
        {
          target,
        }
      )
    );
    consequences.push(
      translate('Strategies stay paused until you resume them.', 'packages')
    );
  }
  return {
    request: {
      scope: form.scope,
      target_id: form.scope === 'GLOBAL' ? null : form.targetId,
      engage: form.engage,
      // Releasing the switch never cancels or flattens anything.
      cancel_open_orders: form.engage && form.cancelOpenOrders,
      flatten_positions: form.engage && form.flattenPositions,
      reason,
    },
    consequences,
  };
}
