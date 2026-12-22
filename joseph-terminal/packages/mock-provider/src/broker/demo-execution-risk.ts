/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO risk checks of the execution client: the security,
 * LIVE mode, kill switch and size/exposure evaluation every order goes
 * through before it is created. They mirror the engine's risk gateway so
 * DEMO allows, blocks or rejects like it; every check is a pure function
 * of the request and the broker state in `DemoRiskContext`.
 */

import {
  Decimal,
  type ErrorCode,
  type Instrument,
  type KillSwitchState,
  type OrderIntentRequest,
  type RiskCheckResult,
  type RiskDecision,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {demoCalendar} from '../market/demo-sessions';
import {
  DEMO_ACCOUNT_ID,
  demoRoutingProblem,
  type DemoAccountSpec,
} from './instruments';
import {
  MAKER_FEE,
  MANUAL_SOURCES,
  MAX_NOTIONAL,
  POLICY_VERSION,
  TAKER_FEE,
} from './demo-execution-constants';
import {isSecurity, tickAt} from './demo-execution-pricing';
import type {LiveArming, PositionBook} from './demo-execution-types';

/**
 * Broker state the DEMO risk checks read; the execution client supplies
 * it, and the checks never modify it.
 */
export interface DemoRiskContext {
  /** Clock in epoch milliseconds (UTC). */
  now: () => number;
  /** Reference mark per instrument id, or null when there is none. */
  mark: (instrumentId: string) => string | null;
  /** Account spec per account id, or null when the account is unknown. */
  account: (accountId: string) => DemoAccountSpec | null;
  /** Instrument the broker lists, or null when it does not list it. */
  instrument: (instrumentId: string) => Instrument | null;
  /** One-way position book per instrument id. */
  positions: ReadonlyMap<string, PositionBook>;
  /** LIVE arming per account id. */
  liveArming: ReadonlyMap<string, LiveArming>;
  /** Kill switch state per `<scope>:<target id>`. */
  killSwitches: ReadonlyMap<string, KillSwitchState>;
  /** Available margin of an account, in the account currency. */
  availableMargin: (accountId: string) => Decimal;
}

/**
 * The DEMO risk evaluation of one request, as the engine reports it in
 * previews and submission results.
 */
export interface DemoRiskEvaluation {
  /** The risk decision with every check. */
  risk: RiskDecision;
  /** The notional (quantity times the reference price). */
  notional: Decimal;
  /** The estimated fee. */
  fee: Decimal;
  /**
   * The margin required (the notional, divided by the leverage for
   * derivatives).
   */
  margin: Decimal;
  /**
   * The reference price (limit, else trigger, else mark; null without
   * any).
   */
  reference: Decimal | null;
}

/**
 * Applies the engine's order rules for an account and instrument.
 *
 * The rules: order types the account lists; DAY only for exchange
 * sessions; intraday odd lots (limit DAY, when `odd_lot`); outside regular
 * trading hours (RTH, when `outside_rth`); orders while the exchange is
 * closed (market orders queue as DAY only when `queue_market_when_closed`;
 * IOC/FOK need a session); and no sells beyond the shares held on
 * long-only cash accounts.
 * @param request Normalized request.
 * @param account Account the order is for.
 * @param instrument Instrument the order trades.
 * @param context Broker state the checks read.
 * @return Failing and warning checks; empty when everything passes.
 */
export function securityChecks(
  request: OrderIntentRequest,
  account: DemoAccountSpec,
  instrument: Instrument,
  context: DemoRiskContext
): RiskCheckResult[] {
  const results: RiskCheckResult[] = [];
  const fail = (
    check: string,
    domain: RiskCheckResult['domain'],
    message: string,
    code: ErrorCode,
    outcome: RiskCheckResult['outcome'] = 'FAIL'
  ) => {
    results.push({
      check,
      domain,
      outcome,
      message,
      code: outcome === 'FAIL' ? code : null,
      observed: null,
      limit: null,
    });
  };
  const caps = account.capabilities;
  if (!caps.order_types.includes(request.order_type)) {
    fail(
      'size.order_type',
      'SIZE',
      translate('{{label}} does not offer {{orderType}} orders.', 'packages', {
        label: account.label,
        orderType: request.order_type.replace('_', '-'),
      }),
      'UNSUPPORTED_ORDER_TYPE'
    );
  }
  const calendar = demoCalendar(instrument.calendar ?? '24x7');
  if (calendar.continuous) {
    if (request.time_in_force === 'DAY') {
      fail(
        'market.time_in_force',
        'MARKET_STATUS',
        translate(
          'DAY applies to exchange sessions; 24x7 markets use GTC, IOC or FOK.',
          'packages'
        ),
        'UNSUPPORTED_ORDER_TYPE'
      );
    }
    return results;
  }
  if (!isSecurity(instrument)) return results;
  const lot =
    instrument.board_lot && Decimal.isValid(instrument.board_lot)
      ? Decimal.parse(instrument.board_lot)
      : null;
  const qty = Decimal.isValid(request.quantity_base)
    ? Decimal.parse(request.quantity_base)
    : Decimal.zero();
  if (lot && !qty.isZero() && qty.cmp(lot) < 0) {
    if (!caps.odd_lot) {
      fail(
        'size.board_lot',
        'SIZE',
        translate(
          'This account cannot send intraday odd-lot orders.',
          'packages'
        ),
        'INVALID_LOT_SIZE'
      );
    } else if (request.order_type !== 'limit') {
      fail(
        'size.board_lot',
        'SIZE',
        translate('Intraday odd-lot orders must be limit orders.', 'packages'),
        'UNSUPPORTED_ORDER_TYPE'
      );
    } else if (request.time_in_force !== 'DAY') {
      fail(
        'size.board_lot',
        'SIZE',
        translate('Intraday odd-lot orders are ROD (DAY) only.', 'packages'),
        'UNSUPPORTED_ORDER_TYPE'
      );
    }
  }
  if (request.outside_rth && !caps.outside_rth) {
    fail(
      'market.outside_rth',
      'MARKET_STATUS',
      translate('This account does not accept outside-RTH orders.', 'packages'),
      'UNSUPPORTED_ORDER_TYPE'
    );
  }
  if (request.side === 'sell' && caps.short_selling === false) {
    const held =
      context.positions.get(request.instrument_id)?.qty ?? Decimal.zero();
    if (qty.cmp(held) > 0) {
      fail(
        'exposure.short_selling',
        'EXPOSURE',
        translate(
          'Long-only cash account: sells are limited to the {{held}} shares held.',
          'packages',
          {held: held.toString()}
        ),
        'RISK_LIMIT'
      );
    }
  }
  const now = context.now();
  if (!calendar.isOpen(now)) {
    if (request.order_type === 'market') {
      if (!caps.queue_market_when_closed) {
        fail(
          'market.session',
          'MARKET_STATUS',
          translate(
            'Market closed; market orders are rejected until the next open.',
            'packages'
          ),
          'VENUE_UNAVAILABLE'
        );
      } else if (request.time_in_force !== 'DAY') {
        fail(
          'market.session',
          'MARKET_STATUS',
          translate(
            'Market closed; submit the market order as DAY to queue it for the next open.',
            'packages'
          ),
          'UNSUPPORTED_ORDER_TYPE'
        );
      } else {
        fail(
          'market.session',
          'MARKET_STATUS',
          translate(
            'Market closed; the market order queues as DAY for the next open.',
            'packages'
          ),
          'UNSUPPORTED_ORDER_TYPE',
          'WARN'
        );
      }
    } else if (
      request.time_in_force === 'IOC' ||
      request.time_in_force === 'FOK'
    ) {
      fail(
        'market.session',
        'MARKET_STATUS',
        translate(
          'Market closed; {{timeInForce}} orders need an open session.',
          'packages',
          {timeInForce: request.time_in_force}
        ),
        'UNSUPPORTED_ORDER_TYPE'
      );
    } else {
      fail(
        'market.session',
        'MARKET_STATUS',
        request.outside_rth
          ? translate(
              'Outside regular hours; the order may fill in extended hours.',
              'packages'
            )
          : translate(
              'Market closed; the order rests until the next open.',
              'packages'
            ),
        'UNSUPPORTED_ORDER_TYPE',
        'WARN'
      );
    }
  }
  return results;
}

/**
 * Returns when an account's current LIVE arming expires.
 * @param accountId Account id.
 * @param liveArming LIVE arming per account id.
 * @param now Clock in epoch milliseconds (UTC).
 * @return Expiry in epoch ms (UTC), or null when the account was never
 *     armed, the arming expired or it was revoked.
 */
export function armedUntil(
  accountId: string,
  liveArming: ReadonlyMap<string, LiveArming>,
  now: () => number
): number | null {
  const arming = liveArming.get(accountId);
  return arming && arming.expiresAtMs > now() ? arming.expiresAtMs : null;
}

/**
 * Returns whether a request can only shrink the current position (engine
 * `RiskContext.risk_reducing`).
 * @param request Order request.
 * @param positions One-way position book per instrument id.
 * @return True for a reduce-only, opposite-side order no larger than the
 *     position.
 */
export function riskReducing(
  request: OrderIntentRequest,
  positions: ReadonlyMap<string, PositionBook>
): boolean {
  if (!request.reduce_only) return false;
  const book = positions.get(request.instrument_id);
  if (!book || book.qty.isZero()) return false;
  const opposite = book.qty.isNegative() ? 'buy' : 'sell';
  const qty = Decimal.isValid(request.quantity_base)
    ? Decimal.parse(request.quantity_base)
    : null;
  return (
    request.side === opposite && qty !== null && qty.cmp(book.qty.abs()) <= 0
  );
}

/**
 * Runs the mode check of a LIVE request (engine `mode.allowed`).
 * @param request LIVE order request.
 * @param account Account, or null when unknown (the check fails).
 * @param context Broker state the check reads.
 * @return The `mode.permitted` result: PASS for an armed manual order or a
 *     source that is neither manual nor a strategy (such as `EMERGENCY`),
 *     WARN for a risk-reducing manual order while disarmed, FAIL
 *     otherwise.
 */
export function liveModeCheck(
  request: OrderIntentRequest,
  account: DemoAccountSpec | null,
  context: DemoRiskContext
): RiskCheckResult {
  const result = (
    outcome: RiskCheckResult['outcome'],
    message: string,
    code: ErrorCode | null = null
  ): RiskCheckResult => ({
    check: 'mode.permitted',
    domain: 'MODE',
    outcome,
    message,
    code,
    observed: null,
    limit: null,
  });
  if (!account || !account.modes.includes('LIVE')) {
    return result(
      'FAIL',
      translate('Live trading is not available in DEMO mode.', 'packages'),
      'LIVE_TRADING_DISABLED'
    );
  }
  if (account.capabilities.status !== 'AVAILABLE') {
    return result(
      'FAIL',
      translate('The venue adapter cannot trade for this account.', 'packages'),
      'TRADE_MODE_DISABLED'
    );
  }
  if (request.source === 'STRATEGY') {
    return result(
      'FAIL',
      translate(
        'AUTO_LIVE needs an enabled deployment with valid consent.',
        'packages'
      ),
      'TRADE_MODE_DISABLED'
    );
  }
  if (!MANUAL_SOURCES.has(request.source)) {
    return result(
      'PASS',
      translate('Live trading is permitted for this scope.', 'packages')
    );
  }
  const until = armedUntil(account.accountId, context.liveArming, context.now);
  if (until !== null) {
    return result(
      'PASS',
      translate(
        'Live is armed until {{time}} UTC (DEMO rehearsal: simulated, nothing reaches a broker).',
        'packages',
        {time: new Date(until).toISOString().slice(11, 16)}
      )
    );
  }
  if (riskReducing(request, context.positions)) {
    return result(
      'WARN',
      translate(
        'Live trading is not armed; risk-reducing order allowed.',
        'packages'
      )
    );
  }
  return result(
    'FAIL',
    translate(
      'Live trading is not armed for this account. Arm it with your step-up code first.',
      'packages'
    ),
    'LIVE_NOT_ARMED'
  );
}

/**
 * Finds an engaged kill switch that covers a request: the global switch,
 * its account's or its strategy version's.
 * @param request Order request.
 * @param killSwitches Kill switch state per `<scope>:<target id>`.
 * @return The first such switch, or null when none is engaged.
 */
export function blockingSwitch(
  request: OrderIntentRequest,
  killSwitches: ReadonlyMap<string, KillSwitchState>
): KillSwitchState | null {
  for (const state of killSwitches.values()) {
    if (!state.engaged) continue;
    if (state.scope === 'GLOBAL') return state;
    if (state.scope === 'ACCOUNT' && state.target_id === request.account_id) {
      return state;
    }
    if (
      state.scope === 'STRATEGY' &&
      request.strategy_version_id &&
      state.target_id === request.strategy_version_id
    ) {
      return state;
    }
  }
  return null;
}

/**
 * Evaluates DEMO risk checks for a normalized request.
 * @param request Normalized request.
 * @param context Broker state the checks read.
 * @return The risk decision (ALLOW when nothing fails, REJECT when a SIZE
 *     check fails, BLOCK otherwise); the notional (quantity times the
 *     reference price); the estimated fee; the margin required (the
 *     notional, divided by the leverage for derivatives); and the
 *     reference price (limit, else trigger, else mark; null without any).
 * @throws `RangeError` when the limit or trigger price is not a decimal
 *     string.
 */
export function evaluateRisk(
  request: OrderIntentRequest,
  context: DemoRiskContext
): DemoRiskEvaluation {
  const checks: RiskCheckResult[] = [];
  const add = (
    check: string,
    domain: RiskCheckResult['domain'],
    outcome: RiskCheckResult['outcome'],
    message: string,
    code: ErrorCode | null = null,
    observed: string | null = null,
    limit: string | null = null
  ) => {
    checks.push({check, domain, outcome, message, code, observed, limit});
  };
  const instrument = context.instrument(request.instrument_id);
  const account = context.account(request.account_id);
  if (request.mode === 'LIVE') {
    checks.push(liveModeCheck(request, account, context));
  } else {
    add(
      'mode.permitted',
      'MODE',
      'PASS',
      translate('{{mode}} mode is enabled for this account.', 'packages', {
        mode: request.mode.toLowerCase(),
      })
    );
  }
  if (account) {
    add(
      'identity.account',
      'IDENTITY',
      'PASS',
      translate('Account belongs to you.', 'packages')
    );
  } else {
    add(
      'identity.account',
      'IDENTITY',
      'FAIL',
      translate('Unknown account.', 'packages'),
      'FORBIDDEN'
    );
  }
  if (account && account.accountId !== DEMO_ACCOUNT_ID) {
    const connected =
      account.status === 'CONNECTED' &&
      account.capabilities.status === 'AVAILABLE';
    if (!connected) {
      add(
        'account.connected',
        'CONNECTIVITY',
        'FAIL',
        account.capabilities.notes[0] ??
          translate('The broker account is not connected.', 'packages'),
        'TRADE_MODE_DISABLED'
      );
    } else if (
      request.mode !== 'LIVE' &&
      !account.modes.includes(request.mode)
    ) {
      add(
        'account.mode',
        'MODE',
        'FAIL',
        translate(
          '{{mode}} orders are not enabled for this account.',
          'packages',
          {mode: request.mode.toLowerCase()}
        ),
        'TRADE_MODE_DISABLED'
      );
    } else {
      add(
        'account.connected',
        'CONNECTIVITY',
        'PASS',
        translate('{{label}} is connected (simulated).', 'packages', {
          label: account.label,
        })
      );
    }
  }
  if (account && instrument) {
    const problem = demoRoutingProblem(account, instrument);
    if (problem) {
      add('account.routing', 'ACCOUNT', 'FAIL', problem, 'UNSUPPORTED');
    }
    for (const check of securityChecks(request, account, instrument, context)) {
      add(
        check.check,
        check.domain,
        check.outcome,
        check.message,
        check.code,
        check.observed,
        check.limit
      );
    }
  }
  if (instrument && instrument.status === 'TRADING') {
    add(
      'market.instrument_trading',
      'MARKET_STATUS',
      'PASS',
      translate('Instrument is trading.', 'packages')
    );
  } else {
    add(
      'market.instrument_trading',
      'MARKET_STATUS',
      'FAIL',
      translate(
        'This instrument is not available in the DEMO broker.',
        'packages'
      ),
      'UNSUPPORTED'
    );
  }
  const markText = context.mark(request.instrument_id);
  if (markText) {
    add(
      'data.mark_fresh',
      'DATA_QUALITY',
      'WARN',
      translate('DEMO marks are synthetic.', 'packages'),
      null,
      markText
    );
  } else {
    add(
      'data.mark_fresh',
      'DATA_QUALITY',
      'FAIL',
      translate('No mark price is available.', 'packages'),
      'MARKET_STALE'
    );
  }
  const mark = markText ? Decimal.parse(markText) : null;
  const reference = request.limit_price
    ? Decimal.parse(request.limit_price)
    : request.trigger_price
      ? Decimal.parse(request.trigger_price)
      : mark;
  const qty = Decimal.isValid(request.quantity_base)
    ? Decimal.parse(request.quantity_base)
    : Decimal.zero();
  let notional = Decimal.zero();
  if (instrument) {
    if (qty.isZero() || qty.cmp(Decimal.parse(instrument.min_qty)) < 0) {
      add(
        'size.lot',
        'SIZE',
        'FAIL',
        translate('Quantity must be at least {{min}}.', 'packages', {
          min: instrument.min_qty,
        }),
        'INVALID_LOT_SIZE',
        qty.toString(),
        instrument.min_qty
      );
    } else {
      add(
        'size.lot',
        'SIZE',
        'PASS',
        translate('Quantity is a multiple of {{lot}}.', 'packages', {
          lot: instrument.lot_size,
        }),
        null,
        qty.toString()
      );
    }
    const boardLot =
      instrument.board_lot && Decimal.isValid(instrument.board_lot)
        ? Decimal.parse(instrument.board_lot)
        : null;
    if (
      boardLot &&
      !qty.isZero() &&
      !qty.isMultipleOf(boardLot) &&
      qty.cmp(boardLot) >= 0
    ) {
      add(
        'size.board_lot',
        'SIZE',
        'FAIL',
        translate(
          '{{exchange}} orders are whole board lots of {{lot}} shares or odd lots below {{lot}} shares.',
          'packages',
          {
            exchange: instrument.listing_exchange ?? 'TWSE',
            lot: boardLot.toString(),
          }
        ),
        'INVALID_LOT_SIZE',
        qty.toString(),
        boardLot.toString()
      );
    }
    const offLadder = [request.limit_price, request.trigger_price].find(
      price =>
        price &&
        Decimal.isValid(price) &&
        !Decimal.parse(price).isMultipleOf(
          tickAt(instrument, Decimal.parse(price))
        )
    );
    if (offLadder) {
      add(
        'size.tick',
        'SIZE',
        'FAIL',
        translate('{{price}} is not on the tick ladder.', 'packages', {
          price: offLadder,
        }),
        'INVALID_TICK_SIZE',
        offLadder
      );
    } else if (
      (request.order_type === 'limit' || request.order_type === 'stop_limit') &&
      !request.limit_price
    ) {
      add(
        'size.tick',
        'SIZE',
        'FAIL',
        translate('A limit price is required.', 'packages'),
        'INVALID_TICK_SIZE'
      );
    } else {
      add(
        'size.tick',
        'SIZE',
        'PASS',
        translate('Prices are multiples of {{tick}}.', 'packages', {
          tick: instrument.tick_size,
        })
      );
    }
    notional = reference ? qty.mul(reference) : Decimal.zero();
    const minNotional = Decimal.parse(instrument.min_notional ?? '0');
    if (reference && notional.cmp(minNotional) < 0) {
      add(
        'size.min_notional',
        'SIZE',
        'FAIL',
        translate('Order value is below {{min}}.', 'packages', {
          min: instrument.min_notional,
        }),
        'MIN_NOTIONAL',
        notional.toFixed(2),
        instrument.min_notional ?? null
      );
    } else {
      add(
        'size.min_notional',
        'SIZE',
        'PASS',
        translate('Order value meets the minimum.', 'packages'),
        null,
        notional.toFixed(2),
        instrument.min_notional ?? null
      );
    }
  }
  const leverage =
    request.leverage && Decimal.isValid(request.leverage)
      ? Decimal.parse(request.leverage)
      : Decimal.parse('1');
  if (leverage.cmp(Decimal.parse('20')) > 0) {
    add(
      'size.leverage',
      'SIZE',
      'FAIL',
      translate('Maximum leverage is 20x.', 'packages'),
      'RISK_LIMIT',
      leverage.toString(),
      '20'
    );
  } else {
    add(
      'size.leverage',
      'SIZE',
      'PASS',
      translate('Leverage {{leverage}}x is within limits.', 'packages', {
        leverage: leverage.toString(),
      }),
      null,
      leverage.toString(),
      '20'
    );
  }
  const cash = isSecurity(instrument);
  const margin = cash || leverage.isZero() ? notional : notional.div(leverage);
  const maxNotional =
    account && account.accountId !== DEMO_ACCOUNT_ID
      ? Decimal.parse(account.maxNotional)
      : MAX_NOTIONAL;
  if (notional.cmp(maxNotional) > 0) {
    add(
      'exposure.max_notional',
      'EXPOSURE',
      'FAIL',
      translate('Order exceeds the account notional limit.', 'packages'),
      'RISK_LIMIT',
      notional.toFixed(2),
      maxNotional.toString()
    );
  } else {
    add(
      'exposure.max_notional',
      'EXPOSURE',
      'PASS',
      translate('Within the account notional limit.', 'packages'),
      null,
      notional.toFixed(2),
      maxNotional.toString()
    );
  }
  const available = context.availableMargin(request.account_id);
  if (!request.reduce_only && margin.cmp(available) > 0) {
    add(
      'account.margin',
      'ACCOUNT',
      'FAIL',
      cash
        ? translate('Not enough cash in the account.', 'packages')
        : translate('Not enough available margin.', 'packages'),
      'INSUFFICIENT_MARGIN',
      margin.toFixed(2),
      available.toFixed(2)
    );
  } else {
    add(
      'account.margin',
      'ACCOUNT',
      'PASS',
      translate('Enough available margin.', 'packages'),
      null,
      margin.toFixed(2),
      available.toFixed(2)
    );
  }
  const engaged = blockingSwitch(request, context.killSwitches);
  if (engaged && !request.reduce_only) {
    add(
      'kill_switch.clear',
      'KILL_SWITCH',
      'FAIL',
      translate(
        'Kill switch engaged ({{scope}}): new opening orders are blocked.',
        'packages',
        {scope: engaged.scope.toLowerCase()}
      ),
      'KILL_SWITCH_ENGAGED'
    );
  } else if (engaged) {
    add(
      'kill_switch.clear',
      'KILL_SWITCH',
      'PASS',
      translate(
        'Risk-reducing order allowed while the kill switch is engaged.',
        'packages'
      )
    );
  } else {
    add(
      'kill_switch.clear',
      'KILL_SWITCH',
      'PASS',
      translate('No kill switch engaged.', 'packages')
    );
  }
  if (request.reduce_only) {
    const book = context.positions.get(request.instrument_id);
    const reduces =
      book &&
      !book.qty.isZero() &&
      (request.side === 'sell'
        ? !book.qty.isNegative()
        : book.qty.isNegative());
    if (!reduces) {
      add(
        'duplicate.reduce_only',
        'DUPLICATE',
        'FAIL',
        translate('Reduce-only order has no position to reduce.', 'packages'),
        'POSITION_UNKNOWN'
      );
    } else {
      add(
        'duplicate.reduce_only',
        'DUPLICATE',
        'PASS',
        translate('Reduces an existing position.', 'packages')
      );
    }
  }
  if (
    request.bracket &&
    (request.bracket.stop_loss ||
      (request.bracket.take_profit?.length ?? 0) > 0)
  ) {
    add(
      'protection.bracket',
      'PROTECTION',
      'PASS',
      translate('Protective orders are simulated in DEMO.', 'packages')
    );
  } else {
    add(
      'protection.bracket',
      'PROTECTION',
      'SKIP',
      translate('No protective orders attached.', 'packages')
    );
  }
  const failures = checks.filter(c => c.outcome === 'FAIL');
  const decision: RiskDecision['decision'] =
    failures.length === 0
      ? 'ALLOW'
      : failures.some(c => c.domain === 'SIZE')
        ? 'REJECT'
        : 'BLOCK';
  const fee = notional.mul(
    request.order_type === 'market' ? TAKER_FEE : MAKER_FEE
  );
  return {
    risk: {
      decision,
      checks,
      policy_version: POLICY_VERSION,
      evaluated_at_ms: context.now(),
      reservation_id: null,
    },
    notional,
    fee,
    margin,
    reference,
  };
}
