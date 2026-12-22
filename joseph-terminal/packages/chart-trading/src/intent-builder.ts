/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Builds contract `OrderIntentRequest`s from ticket inputs.
 *
 * A request is an order intent, not an order: nothing here sends it. The
 * ticket sends it to the execution engine for a preview, and only an
 * explicit confirm submits the previewed intent. Quantities are floored to
 * the lot size (rounding never increases exposure) and prices are rounded to
 * the nearest tick, all with exact `Decimal` arithmetic on the typed text;
 * the request carries them as decimal strings. The server re-validates
 * everything; these checks exist so the user sees problems before
 * previewing.
 *
 * Exchange-listed stocks and ETFs follow the cash-equity rules of
 * `equity.ts` (whole shares, or board and odd lots on TWSE, the Taiwan Stock
 * Exchange, and TPEx, the Taipei Exchange; tick ladders, daily price limits,
 * the broker's time in force, no leverage); published rates cannot be
 * traded.
 */

import {
  Decimal,
  parseInstrumentId,
  type AccountSummary,
  type Bracket,
  type Instrument,
  type IntentSource,
  type MarginMode,
  type OrderIntentRequest,
  type OrderMode,
  type OrderSide,
  type OrderType,
  type PositionEffect,
  type PriceBasis,
  type TimeInForce,
  type BarCalendar,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {
  accountInstrumentMismatch,
  boardLotOf,
  closedMarketProblem,
  equityTimeInForce,
  heldShares,
  formatEquityPrice,
  formatShares,
  isCashEquityId,
  isOnTickLadder,
  isRateInstrumentId,
  outsideRthSupport,
  parseEquityQuantity,
  priceLimitBand,
  roundToTickLadder,
  tickAt,
  withOutsideRth,
  withinPriceLimit,
} from './equity';
import {formatStep} from './format';

/** Raw ticket inputs as typed by the user (strings keep exactness). */
export interface TicketInputs {
  /** Canonical instrument id. */
  instrumentId: string;
  /** Selected trading account, or null when none is selected. */
  accountId: string | null;
  /** Buy or sell. */
  side: OrderSide;
  /** Order type. */
  orderType: OrderType;
  /**
   * Quantity text in base units; for cash equities, whole shares, or board
   * lots (張) when the instrument has a board lot and `lotMode` is not `odd`.
   */
  quantity: string;
  /** Limit price text (limit and stop-limit). */
  limitPrice: string;
  /** Trigger price text (stop orders). */
  triggerPrice: string;
  /** Price used to trigger stop orders. */
  triggerBasis: PriceBasis;
  /**
   * Time in force; cash equities accept what the broker lists (see
   * `equityTimeInForce`). Market orders on other venues are sent IOC.
   */
  timeInForce: TimeInForce;
  /** Whether the order may only reduce a position; drops stop/target. */
  reduceOnly: boolean;
  /** Leverage text, empty for venue default. */
  leverage: string;
  /** Margin mode. */
  marginMode: MarginMode;
  /** Stop-loss trigger text, empty for none. */
  stopLoss: string;
  /** Take-profit trigger text, empty for none. */
  takeProfit: string;
  /** Order mode; LIVE only when the account permits it. */
  mode: OrderMode;
  /** Position effect; reduce-only orders are sent as `reduce`. */
  positionEffect: PositionEffect;
  /** Origin of the intent, e.g. `MANUAL_TICKET` or `CHART`. */
  source: IntentSource;
  /** Cash equities with a board lot: whole lots (張) or odd-lot shares. */
  lotMode?: 'board' | 'odd';
  /**
   * Interactive Brokers (IBKR): allow fills outside regular trading hours
   * (RTH).
   */
  outsideRth?: boolean;
}

/** Severity of a ticket issue. */
export type IssueSeverity = 'error' | 'warning';

/** A problem found in the ticket inputs. */
export interface TicketIssue {
  /** Input field the issue belongs to, or `notional` for the order value. */
  field: keyof TicketInputs | 'notional';
  /** Error blocks previewing; warning is informational. */
  severity: IssueSeverity;
  /** Plain-language explanation including how to fix it. */
  message: string;
}

/** Result of building an intent. */
export interface BuildResult {
  /** The request, or null when blocking errors exist. */
  request: OrderIntentRequest | null;
  /** Problems found (errors and warnings). */
  issues: TicketIssue[];
  /**
   * Quantity to send (lot-floored base units, or shares for cash equities),
   * or null when missing or invalid.
   */
  quantity: Decimal | null;
  /** Tick-rounded limit price, or null when invalid or not needed. */
  limitPrice: Decimal | null;
  /** Tick-rounded trigger price, or null when invalid or not needed. */
  triggerPrice: Decimal | null;
}

/**
 * Instrument fields the ticket reads: precision and limits, trading status,
 * names and the cash-equity rules.
 */
export type InstrumentPrecision = Pick<
  Instrument,
  | 'instrument_id'
  | 'tick_size'
  | 'lot_size'
  | 'min_qty'
  | 'max_qty'
  | 'min_notional'
  | 'max_leverage'
  | 'display_symbol'
  | 'status'
> &
  Partial<
    Pick<
      Instrument,
      | 'tick_ladder'
      | 'price_limit_pct'
      | 'board_lot'
      | 'calendar'
      | 'listing_exchange'
      | 'name'
      | 'local_name'
    >
  > & {key: Pick<Instrument['key'], 'canonical_base' | 'quote'>};

/** Account and market context of cash-equity orders. */
export interface TicketContext {
  /** Selected account (broker rules: time in force, outside RTH). */
  account?: AccountSummary | null;
  /** Previous session close, the reference of daily price limits. */
  reference?: Decimal | null;
  /** Session calendar of the instrument (closed-market rules). */
  calendar?: BarCalendar | null;
  /** Clock for the closed-market rules, UTC epoch ms; `Date.now()` if unset. */
  nowMs?: number;
}

/**
 * Creates default ticket inputs.
 * @param instrumentId Canonical instrument id.
 * @param accountId Account id, or null when none is selected.
 * @return Empty inputs for a paper limit buy, GTC (good till canceled).
 */
export function defaultTicketInputs(
  instrumentId: string,
  accountId: string | null
): TicketInputs {
  return {
    instrumentId,
    accountId,
    side: 'buy',
    orderType: 'limit',
    quantity: '',
    limitPrice: '',
    triggerPrice: '',
    triggerBasis: 'mark',
    timeInForce: 'GTC',
    reduceOnly: false,
    leverage: '',
    marginMode: 'isolated',
    stopLoss: '',
    takeProfit: '',
    mode: 'PAPER',
    positionEffect: 'open',
    source: 'MANUAL_TICKET',
  };
}

/**
 * Parses optional decimal text.
 * @param text User text; thousands separators are allowed.
 * @return Decimal, null when empty, or undefined when invalid.
 */
function parseOptional(text: string): Decimal | null | undefined {
  // Users paste grouped numbers such as `95,000`; commas are separators only.
  const trimmed = text.trim().replace(/,/g, '');
  if (trimmed === '') return null;
  return Decimal.isValid(trimmed) ? Decimal.parse(trimmed) : undefined;
}

/**
 * Returns whether an order type needs a limit price.
 * @param type Order type.
 * @return True for limit and stop-limit.
 */
export function needsLimitPrice(type: OrderType): boolean {
  return type === 'limit' || type === 'stop_limit';
}

/**
 * Returns whether an order type needs a trigger price.
 * @param type Order type.
 * @return True for stop-market and stop-limit.
 */
export function needsTriggerPrice(type: OrderType): boolean {
  return type === 'stop_market' || type === 'stop_limit';
}

/**
 * Validates and normalizes ticket inputs into an intent request. Cash
 * equities are delegated to `buildEquityIntentRequest`; rates always fail.
 * @param inputs Raw inputs.
 * @param instrument Instrument precision, or null while loading.
 * @param markPrice Mark price used for the notional and stop/target side
 *     checks when the order has no limit or trigger price, or null.
 * @param context Account, previous close and calendar (cash equities).
 * @return The request (null when any error blocks it), every issue found,
 *     and the normalized quantity and prices.
 */
export function buildIntentRequest(
  inputs: TicketInputs,
  instrument: InstrumentPrecision | null,
  markPrice: Decimal | null,
  context: TicketContext = {}
): BuildResult {
  if (isRateInstrumentId(inputs.instrumentId)) {
    return {
      request: null,
      issues: [
        {
          field: 'instrumentId',
          severity: 'error',
          message: translate(
            'Rates are published values and cannot be traded.',
            'packages'
          ),
        },
      ],
      quantity: null,
      limitPrice: null,
      triggerPrice: null,
    };
  }
  if (isCashEquityId(inputs.instrumentId)) {
    return buildEquityIntentRequest(inputs, instrument, markPrice, context);
  }
  const issues: TicketIssue[] = [];
  const error = (field: TicketIssue['field'], message: string) =>
    issues.push({field, severity: 'error', message});
  const warn = (field: TicketIssue['field'], message: string) =>
    issues.push({field, severity: 'warning', message});
  const empty: BuildResult = {
    request: null,
    issues,
    quantity: null,
    limitPrice: null,
    triggerPrice: null,
  };
  if (!instrument) {
    error(
      'instrumentId',
      translate('Instrument details are still loading.', 'packages')
    );
    return empty;
  }
  if (instrument.status !== 'TRADING') {
    error(
      'instrumentId',
      translate(
        'This instrument is {{status}} at the venue; new orders are blocked.',
        'packages',
        {status: instrument.status.toLowerCase()}
      )
    );
  }
  if (!inputs.accountId) {
    error('accountId', translate('Choose a trading account.', 'packages'));
  }
  const tick = Decimal.parse(instrument.tick_size);
  const lot = Decimal.parse(instrument.lot_size);

  const rawQty = parseOptional(inputs.quantity);
  let quantity: Decimal | null = null;
  if (rawQty === null) {
    error('quantity', translate('Enter a quantity.', 'packages'));
  } else if (rawQty === undefined || rawQty.isNegative()) {
    error(
      'quantity',
      translate('Quantity must be a positive number.', 'packages')
    );
  } else {
    // Flooring, not rounding: the sent quantity never exceeds the typed one.
    quantity = rawQty.floorToStep(lot);
    if (!quantity.eq(rawQty)) {
      warn(
        'quantity',
        translate(
          'Rounded down to the lot size {{lot}}: {{quantity}}.',
          'packages',
          {
            lot: instrument.lot_size,
            quantity: formatStep(quantity.toString(), instrument.lot_size),
          }
        )
      );
    }
    if (quantity.isZero()) {
      error(
        'quantity',
        translate(
          'Quantity rounds to zero. The lot size is {{lot}}.',
          'packages',
          {
            lot: instrument.lot_size,
          }
        )
      );
    } else if (quantity.cmp(Decimal.parse(instrument.min_qty)) < 0) {
      error(
        'quantity',
        translate('Minimum quantity is {{min}}.', 'packages', {
          min: instrument.min_qty,
        })
      );
    }
    if (
      instrument.max_qty &&
      quantity.cmp(Decimal.parse(instrument.max_qty)) > 0
    ) {
      error(
        'quantity',
        translate('Maximum quantity is {{max}}.', 'packages', {
          max: instrument.max_qty,
        })
      );
    }
  }

  const price = (
    text: string,
    field: 'limitPrice' | 'triggerPrice',
    label: string
  ): Decimal | null => {
    const parsed = parseOptional(text);
    if (parsed === null) {
      error(
        field,
        translate('Enter a {{label}}.', 'packages', {
          label: translate(label, 'packages'),
        })
      );
      return null;
    }
    if (parsed === undefined || parsed.isNegative() || parsed.isZero()) {
      error(
        field,
        translate('{{label}} must be a positive number.', 'packages', {
          label: capitalize(translate(label, 'packages')),
        })
      );
      return null;
    }
    const rounded = parsed.roundToStep(tick);
    if (!rounded.eq(parsed)) {
      warn(
        field,
        translate('Rounded to the tick size {{tick}}: {{price}}.', 'packages', {
          tick: instrument.tick_size,
          price: formatStep(rounded.toString(), instrument.tick_size),
        })
      );
    }
    return rounded;
  };
  const limitPrice = needsLimitPrice(inputs.orderType)
    ? price(inputs.limitPrice, 'limitPrice', 'limit price')
    : null;
  const triggerPrice = needsTriggerPrice(inputs.orderType)
    ? price(inputs.triggerPrice, 'triggerPrice', 'trigger price')
    : null;

  const leverage = parseOptional(inputs.leverage);
  if (leverage === undefined || (leverage !== null && leverage.isZero())) {
    error(
      'leverage',
      translate('Leverage must be a positive number.', 'packages')
    );
  } else if (
    leverage &&
    instrument.max_leverage &&
    leverage.cmp(Decimal.parse(instrument.max_leverage)) > 0
  ) {
    error(
      'leverage',
      translate('Maximum leverage is {{max}}x.', 'packages', {
        max: instrument.max_leverage,
      })
    );
  }

  // The expected fill price: the limit, else the trigger, else the mark (for
  // market orders).
  const reference = limitPrice ?? triggerPrice ?? markPrice;
  if (quantity && reference && instrument.min_notional) {
    const notional = quantity.mul(reference);
    if (notional.cmp(Decimal.parse(instrument.min_notional)) < 0) {
      error(
        'notional',
        translate(
          'Order value {{value}} is below the venue minimum of {{min}} {{quote}}.',
          'packages',
          {
            value: notional.toFixed(2),
            min: instrument.min_notional,
            quote: instrument.key.quote,
          }
        )
      );
    }
  }

  const stopLoss = parseOptional(inputs.stopLoss);
  const takeProfit = parseOptional(inputs.takeProfit);
  const entry = reference;
  if (stopLoss === undefined) {
    error('stopLoss', translate('Stop-loss must be a number.', 'packages'));
  }
  if (takeProfit === undefined) {
    error('takeProfit', translate('Take-profit must be a number.', 'packages'));
  }
  const roundedStop = stopLoss ? stopLoss.roundToStep(tick) : null;
  const roundedTarget = takeProfit ? takeProfit.roundToStep(tick) : null;
  if (entry && roundedStop) {
    const wrongSide =
      inputs.side === 'buy'
        ? roundedStop.cmp(entry) >= 0
        : roundedStop.cmp(entry) <= 0;
    if (wrongSide) {
      error(
        'stopLoss',
        inputs.side === 'buy'
          ? translate(
              'A buy stop-loss must be below the entry price.',
              'packages'
            )
          : translate(
              'A sell stop-loss must be above the entry price.',
              'packages'
            )
      );
    }
  }
  if (entry && roundedTarget) {
    const wrongSide =
      inputs.side === 'buy'
        ? roundedTarget.cmp(entry) <= 0
        : roundedTarget.cmp(entry) >= 0;
    if (wrongSide) {
      error(
        'takeProfit',
        inputs.side === 'buy'
          ? translate(
              'A buy take-profit must be above the entry price.',
              'packages'
            )
          : translate(
              'A sell take-profit must be below the entry price.',
              'packages'
            )
      );
    }
  }
  if (inputs.reduceOnly && (roundedStop || roundedTarget)) {
    warn(
      'reduceOnly',
      translate(
        'Reduce-only orders ignore attached stop-loss and take-profit.',
        'packages'
      )
    );
  }

  if (issues.some(issue => issue.severity === 'error') || !quantity) {
    return {...empty, quantity, limitPrice, triggerPrice};
  }
  // A single take-profit closes the whole position (`fraction` 1).
  const bracket: Bracket | null =
    !inputs.reduceOnly && (roundedStop || roundedTarget)
      ? {
          stop_loss: roundedStop
            ? {trigger: roundedStop.toString(), basis: 'mark'}
            : null,
          take_profit: roundedTarget
            ? [{trigger: roundedTarget.toString(), fraction: '1'}]
            : [],
        }
      : null;
  const request: OrderIntentRequest = {
    // A missing account is an error above, so `?? ''` only satisfies the type.
    account_id: inputs.accountId ?? '',
    instrument_id: instrument.instrument_id,
    side: inputs.side,
    position_effect: inputs.reduceOnly ? 'reduce' : inputs.positionEffect,
    order_type: inputs.orderType,
    quantity_base: quantity.toString(),
    limit_price: limitPrice ? limitPrice.toString() : null,
    trigger_price: triggerPrice ? triggerPrice.toString() : null,
    trigger_basis: triggerPrice ? inputs.triggerBasis : null,
    // A market order cannot rest on the book: immediate or cancel (IOC).
    time_in_force: inputs.orderType === 'market' ? 'IOC' : inputs.timeInForce,
    reduce_only: inputs.reduceOnly,
    margin_mode: inputs.marginMode,
    leverage: leverage ? leverage.toString() : null,
    bracket,
    mode: inputs.mode,
    source: inputs.source,
    strategy_version_id: null,
    signal_id: null,
    expires_at_ms: null,
    preview_token: null,
  };
  return {request, issues, quantity, limitPrice, triggerPrice};
}

/**
 * Validates and normalizes a cash-equity order (stock or ETF): whole
 * shares or TWSE/TPEx board and odd lots, tick-ladder prices inside the
 * daily price limit, broker time in force, closed-market rules and IBKR's
 * outside-RTH flag. No leverage, reduce-only, margin or attached stop/target.
 * @param inputs Raw inputs.
 * @param instrument Instrument (with ladder, limit and board lot), or null
 *     while loading.
 * @param markPrice Last or mark price used for the notional check when the
 *     order has no limit or trigger price, or null.
 * @param context Account, previous close and session calendar.
 * @return The request (null when any error blocks it), every issue found,
 *     and the quantity in shares and the normalized prices.
 */
export function buildEquityIntentRequest(
  inputs: TicketInputs,
  instrument: InstrumentPrecision | null,
  markPrice: Decimal | null,
  context: TicketContext = {}
): BuildResult {
  const issues: TicketIssue[] = [];
  const error = (field: TicketIssue['field'], message: string) =>
    issues.push({field, severity: 'error', message});
  const warn = (field: TicketIssue['field'], message: string) =>
    issues.push({field, severity: 'warning', message});
  const empty: BuildResult = {
    request: null,
    issues,
    quantity: null,
    limitPrice: null,
    triggerPrice: null,
  };
  if (!instrument) {
    error(
      'instrumentId',
      translate('Instrument details are still loading.', 'packages')
    );
    return empty;
  }
  if (instrument.status !== 'TRADING') {
    error(
      'instrumentId',
      translate(
        'This instrument is {{status}} at the exchange; new orders are blocked.',
        'packages',
        {status: instrument.status.toLowerCase()}
      )
    );
  }
  const account = context.account ?? null;
  if (!inputs.accountId) {
    error('accountId', translate('Choose a broker account.', 'packages'));
  }
  if (account) {
    const mismatch = accountInstrumentMismatch(
      account,
      instrument.instrument_id,
      instrument
    );
    if (mismatch) error('accountId', mismatch);
  }
  const hasBoardLot = boardLotOf(instrument) !== null;
  const oddLot = hasBoardLot && inputs.lotMode === 'odd';
  const parsed = parseEquityQuantity(
    instrument,
    oddLot ? 'odd' : 'board',
    inputs.quantity
  );
  const quantity = parsed.shares;
  if (parsed.error) error('quantity', parsed.error);
  if (quantity) {
    if (quantity.cmp(Decimal.parse(instrument.min_qty)) < 0) {
      error(
        'quantity',
        translate('Minimum quantity is {{min}} shares.', 'packages', {
          min: instrument.min_qty,
        })
      );
    }
    if (
      instrument.max_qty &&
      quantity.cmp(Decimal.parse(instrument.max_qty)) > 0
    ) {
      error(
        'quantity',
        translate('Maximum quantity is {{max}} shares.', 'packages', {
          max: instrument.max_qty,
        })
      );
    }
    if (
      account &&
      inputs.side === 'sell' &&
      account.capabilities.short_selling === false
    ) {
      const held = heldShares(account, instrument.instrument_id);
      if (quantity.cmp(held) > 0) {
        error(
          'quantity',
          translate(
            'This cash account cannot sell short: it holds {{held}}.',
            'packages',
            {
              held: held.isZero()
                ? translate('no shares', 'packages')
                : formatShares(instrument, held),
            }
          )
        );
      }
    }
  }
  if (oddLot) {
    if (account && account.capabilities.odd_lot !== true) {
      error(
        'lotMode',
        translate(
          'This account cannot send intraday odd-lot orders.',
          'packages'
        )
      );
    }
    if (inputs.orderType !== 'limit') {
      error(
        'orderType',
        translate('Intraday odd-lot orders are limit orders only.', 'packages')
      );
    }
  }
  if (account && !account.capabilities.order_types.includes(inputs.orderType)) {
    error(
      'orderType',
      translate(
        'This account does not offer {{orderType}} orders.',
        'packages',
        {
          orderType: ORDER_TYPE_NAMES[inputs.orderType],
        }
      )
    );
  }
  const band = priceLimitBand(instrument, context.reference ?? null);
  const price = (
    text: string,
    field: 'limitPrice' | 'triggerPrice',
    label: string
  ): Decimal | null => {
    const raw = text.trim().replace(/,/g, '');
    if (raw === '') {
      error(
        field,
        translate('Enter a {{label}}.', 'packages', {
          label: translate(label, 'packages'),
        })
      );
      return null;
    }
    if (!Decimal.isValid(raw) || Decimal.parse(raw).cmp(Decimal.zero()) <= 0) {
      error(
        field,
        translate('{{label}} must be a positive number.', 'packages', {
          label: capitalize(translate(label, 'packages')),
        })
      );
      return null;
    }
    const parsedPrice = Decimal.parse(raw);
    let rounded = parsedPrice;
    if (!isOnTickLadder(instrument, parsedPrice)) {
      rounded = roundToTickLadder(instrument, parsedPrice);
      const ladder = (instrument.tick_ladder ?? []).length > 0;
      warn(
        field,
        translate(
          ladder
            ? 'Rounded to the tick ladder ({{tick}} at this price): {{price}}.'
            : 'Rounded to the tick size ({{tick}} at this price): {{price}}.',
          'packages',
          {
            tick: tickAt(instrument, rounded).toString(),
            price: formatEquityPrice(instrument, rounded),
          }
        )
      );
    }
    if (band && !withinPriceLimit(band, rounded)) {
      error(
        field,
        translate(
          "{{label}} {{price}} is outside today's price limit {{lower}} – {{upper}} (±{{pct}}% of the {{reference}} reference close).",
          'packages',
          {
            label: capitalize(translate(label, 'packages')),
            price: formatEquityPrice(instrument, rounded),
            lower: formatEquityPrice(instrument, band.lower),
            upper: formatEquityPrice(instrument, band.upper),
            pct: band.pct.toString(),
            reference: formatEquityPrice(instrument, band.reference),
          }
        )
      );
    }
    return rounded;
  };
  const limitPrice = needsLimitPrice(inputs.orderType)
    ? price(inputs.limitPrice, 'limitPrice', 'limit price')
    : null;
  const triggerPrice = needsTriggerPrice(inputs.orderType)
    ? price(inputs.triggerPrice, 'triggerPrice', 'trigger price')
    : null;

  const tif = equityTimeInForce(account, oddLot ? 'odd' : 'board');
  if (oddLot && inputs.timeInForce !== 'DAY') {
    error(
      'timeInForce',
      translate('Intraday odd-lot orders are DAY (ROD) only.', 'packages')
    );
  } else if (account && !tif.options.includes(inputs.timeInForce)) {
    error(
      'timeInForce',
      tif.options.length > 0
        ? translate(
            'This account accepts {{options}} for stocks and ETFs.',
            'packages',
            {
              options: tif.options.join(', '),
            }
          )
        : (tif.note ??
            translate('This account lists no time in force.', 'packages'))
    );
  }
  const rth = outsideRthSupport(account);
  if (inputs.outsideRth && rth.shown && !rth.enabled && rth.reason) {
    error('outsideRth', rth.reason);
  }
  if (
    inputs.outsideRth &&
    rth.shown &&
    (inputs.orderType === 'market' || inputs.orderType === 'stop_market')
  ) {
    error(
      'outsideRth',
      translate(
        'Outside regular hours applies to limit and stop-limit orders.',
        'packages'
      )
    );
  }
  if (context.calendar) {
    const closed = closedMarketProblem(
      context.calendar,
      context.nowMs ?? Date.now(),
      account,
      {orderType: inputs.orderType, timeInForce: inputs.timeInForce}
    );
    if (closed) error('orderType', closed);
  }

  const reference = limitPrice ?? triggerPrice ?? markPrice;
  if (quantity && reference && instrument.min_notional) {
    const notional = quantity.mul(reference);
    if (notional.cmp(Decimal.parse(instrument.min_notional)) < 0) {
      error(
        'notional',
        translate(
          'Order value {{value}} is below the minimum of {{min}} {{quote}}.',
          'packages',
          {
            value: notional.toFixed(2),
            min: instrument.min_notional,
            quote: instrument.key.quote,
          }
        )
      );
    }
  }

  if (issues.some(issue => issue.severity === 'error') || !quantity) {
    return {...empty, quantity, limitPrice, triggerPrice};
  }
  const request = withOutsideRth(
    {
      account_id: inputs.accountId ?? '',
      instrument_id: instrument.instrument_id,
      side: inputs.side,
      position_effect: inputs.positionEffect,
      order_type: inputs.orderType,
      quantity_base: quantity.toString(),
      limit_price: limitPrice ? limitPrice.toString() : null,
      trigger_price: triggerPrice ? triggerPrice.toString() : null,
      // Stocks and ETFs have no mark price, so stops trigger on the last trade.
      trigger_basis: triggerPrice ? 'last' : null,
      time_in_force: inputs.timeInForce,
      reduce_only: false,
      leverage: null,
      bracket: null,
      mode: inputs.mode,
      source: inputs.source,
      strategy_version_id: null,
      signal_id: null,
      expires_at_ms: null,
      preview_token: null,
    },
    account,
    inputs.outsideRth === true
  );
  return {request, issues, quantity, limitPrice, triggerPrice};
}

/**
 * Capitalizes the first letter.
 * @param text Text.
 * @return The text with its first character upper-cased.
 */
function capitalize(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** Human names for order types. */
const ORDER_TYPE_NAMES: Readonly<Record<OrderType, string>> = {
  market: 'market',
  limit: 'limit',
  stop_market: 'stop-market',
  stop_limit: 'stop-limit',
};

/**
 * Returns the human name of an order type.
 * @param type Order type.
 * @return Lowercase name such as `stop-market`.
 */
export function orderTypeName(type: OrderType): string {
  return ORDER_TYPE_NAMES[type];
}

/**
 * Builds the confirm-button label naming the exact action.
 * @param request Normalized request (from the preview).
 * @param instrument Instrument precision used to format quantity and prices.
 * @return Text such as `Place paper limit buy 0.010 BTC at 95,000.0`.
 */
export function describeAction(
  request: OrderIntentRequest,
  instrument: InstrumentPrecision
): string {
  if (isCashEquityId(request.instrument_id)) {
    return describeEquityAction(request, instrument);
  }
  const mode = request.mode.toLowerCase();
  const qty = formatStep(request.quantity_base, instrument.lot_size);
  const base = instrument.key.canonical_base;
  const parts = [
    translate(
      request.reduce_only
        ? 'Place {{mode}} {{orderType}} {{side}} to reduce {{quantity}} {{base}}'
        : 'Place {{mode}} {{orderType}} {{side}} {{quantity}} {{base}}',
      'packages',
      {
        mode,
        orderType: ORDER_TYPE_NAMES[request.order_type],
        side: request.side,
        quantity: qty,
        base,
      }
    ),
  ];
  if (request.trigger_price) {
    parts.push(
      translate('triggered at {{price}}', 'packages', {
        price: formatStep(request.trigger_price, instrument.tick_size),
      })
    );
  }
  if (request.limit_price) {
    parts.push(
      translate('at {{price}}', 'packages', {
        price: formatStep(request.limit_price, instrument.tick_size),
      })
    );
  }
  return parts.join(' ');
}

/**
 * Builds the confirm-button label of a cash-equity order.
 * @param request Normalized request (from the preview).
 * @param instrument Instrument used to format lots, shares and prices.
 * @return Text such as `Place paper limit buy 2 張 (2,000 shares) 9901 at
 *     585 TWD`.
 */
export function describeEquityAction(
  request: OrderIntentRequest,
  instrument: InstrumentPrecision
): string {
  const mode = request.mode.toLowerCase();
  const symbol =
    instrument.display_symbol ||
    parseInstrumentId(request.instrument_id).venueMarketId;
  const qty = formatShares(instrument, Decimal.parse(request.quantity_base));
  const parts = [
    translate(
      'Place {{mode}} {{orderType}} {{side}} {{quantity}} {{symbol}}',
      'packages',
      {
        mode,
        orderType: ORDER_TYPE_NAMES[request.order_type],
        side: request.side,
        quantity: qty,
        symbol,
      }
    ),
  ];
  if (request.trigger_price) {
    parts.push(
      translate('triggered at {{price}}', 'packages', {
        price: formatEquityPrice(
          instrument,
          Decimal.parse(request.trigger_price)
        ),
      })
    );
  }
  if (request.limit_price) {
    parts.push(
      translate('at {{price}}', 'packages', {
        price: formatEquityPrice(
          instrument,
          Decimal.parse(request.limit_price)
        ),
      })
    );
  }
  return parts.join(' ');
}
