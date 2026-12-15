/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview DEMO paper broker implementing `ExecutionClient` in the
 * browser for offline development and tests.
 *
 * It imitates the server contract (preview tokens, idempotency, risk
 * decisions, order lifecycle, kill switch, audit chain) so features can be
 * built without a backend. It is a simulation: no order ever reaches a
 * venue, and the authoritative Risk Gateway and order management system
 * (OMS) live in the execution engine. The fill model is documented on
 * `DemoExecutionClient`.
 *
 * Accounts: the USD paper account (crypto and US securities) and the TWD
 * paper account, plus simulated broker accounts (IBKR paper for
 * Nasdaq/NYSE/Cboe BZX, a SinoPac Shioaji simulation for TWSE and TPEx, a
 * SinoPac live account without credentials and Cathay awaiting its API
 * SDK). Orders route like the engine: IBKR trades XNYS listings, Taiwan
 * brokers XTAI listings (TWSE and TPEx). Stock orders use whole shares
 * (Taiwan board lots or odd lots), tick-ladder prices and cash, never
 * leverage.
 *
 * LIVE: like the engine, manual LIVE orders need a server-side arming of
 * the account (`grantAccountLiveConsent` with a step-up code, here
 * `DEMO_STEP_UP_CODE`), which expires by the injected clock and can be
 * revoked; without it the mode check fails with `LIVE_NOT_ARMED` and only
 * risk-reducing orders pass (with a warning). No default DEMO account
 * offers LIVE; the opt-in `liveRehearsal` option adds a simulated IBKR live
 * account to rehearse arming. Nothing ever reaches a venue.
 */

export type {DemoBrokerEvent, DemoBrokerOptions} from './demo-execution-types';

import {
  ApiError,
  Decimal,
  type AccountList,
  type AccountLiveConsentRequest,
  type AccountSummary,
  type AmendRequest,
  type AuditEventList,
  type ClosePositionRequest,
  type Deployment,
  type DeploymentList,
  type DeploymentRequest,
  type ExecutionClient,
  type Fill,
  type FillList,
  type Instrument,
  type KillSwitchList,
  type KillSwitchRequest,
  type KillSwitchState,
  type Order,
  type OrderIntent,
  type OrderIntentRequest,
  type OrderList,
  type OrderPreview,
  type OrderState,
  type Position,
  type PositionList,
  type SubmitIntentResponse,
} from '@joseph/contracts';
import {canonicalJson} from '../strategy/sha256';
import {
  DEMO_ACCOUNTS,
  DEMO_ACCOUNT_ID,
  DEMO_BROKER_INSTRUMENTS,
  DEMO_LIVE_ARM_MAX_MS,
  DEMO_LIVE_REHEARSAL_ACCOUNT,
  DEMO_MARKS,
  DEMO_STEP_UP_CODE,
  DEMO_TENANT_ID,
  DEMO_USER_ID,
  type DemoAccountSpec,
} from './instruments';
import {DemoAuditLog} from './demo-execution-audit';
import {
  MAKER_FEE,
  PREVIEW_TTL_MS,
  SLIPPAGE,
  TAKER_FEE,
  TERMINAL,
} from './demo-execution-constants';
import {apiError} from './demo-execution-errors';
import {DemoBrokerEventBus} from './demo-execution-events';
import {isSecurity, roundToTick, tickAt} from './demo-execution-pricing';
import {
  armedUntil,
  evaluateRisk,
  type DemoRiskContext,
  type DemoRiskEvaluation,
} from './demo-execution-risk';
import type {
  DemoBrokerEvent,
  DemoBrokerOptions,
  LiveArming,
  PositionBook,
} from './demo-execution-types';

/**
 * DEMO implementation of the execution client.
 *
 * Order lifecycle and fill model (every delay goes through `schedule`):
 *
 * - An allowed intent creates a primary order in `SUBMITTING`. After
 *   `ackDelayMs` the simulated venue acknowledges it (`ACKNOWLEDGED`) and
 *   `tryFill` runs once; only an amend runs it again. Mark changes alone
 *   never re-check a resting order, and nothing fills without a mark.
 * - Fill price: a market order fills at the mark plus `SLIPPAGE` (buys) or
 *   minus it (sells). A limit order is marketable when a buy limit is at or
 *   above the mark (a sell limit at or below it) and then fills at the
 *   better of its limit and the mark. A stop order triggers when the mark
 *   reaches its trigger (at or above for buys, at or below for sells) and
 *   fills at the mark, `stop_limit` included. The price is rounded to the
 *   nearest tick of the instrument's ladder at that price.
 * - Timing: with `partialFills` (the default) the first fill of an
 *   acknowledged order is half the remaining quantity floored to the lot
 *   size, after `fillDelayMs`; the rest follows after another `fillDelayMs`
 *   at the same price. Otherwise, or when the half is zero or the whole
 *   quantity, one fill follows after `fillDelayMs`.
 * - An order that is not marketable rests. With `restingFillDelayMs` set, a
 *   resting primary order fills in full at its limit (or trigger) price
 *   after that delay, as if the market had come to it.
 * - Fees: market orders pay `TAKER_FEE`, every other fill `MAKER_FEE`, on
 *   the fill notional, booked in the account currency.
 * - Reduce-only fills are clamped to the open position. An order with
 *   nothing to reduce is canceled, and so is the remainder of one that
 *   flattens the position.
 * - Positions are one-way and netted per instrument (one book per
 *   instrument id, not per account). Opposite-side fills realize PnL
 *   against the average entry; crossing through flat reopens at the fill
 *   price.
 * - When a primary order with a bracket fills completely, its stop-loss
 *   (stop-market) and take-profit (limit) children are placed as reduce-only
 *   GTC orders for the filled quantity. They start `ACKNOWLEDGED`, fill only
 *   when an amend makes them marketable and are canceled once the position
 *   is flat.
 */
export class DemoExecutionClient implements ExecutionClient {
  private readonly now: () => number;
  private readonly schedule: (task: () => void, delayMs: number) => void;
  private readonly mark: (instrumentId: string) => string | null;
  private readonly ackDelayMs: number;
  private readonly fillDelayMs: number;
  private readonly restingFillDelayMs: number | null;
  private readonly partialFills: boolean;
  private readonly startingEquity: Decimal;
  private readonly accountSpecs: readonly DemoAccountSpec[];
  /** Starting equity per account id; PnL and fees are applied on read. */
  private readonly accountEquity = new Map<string, Decimal>();
  private readonly liveArming = new Map<string, LiveArming>();
  private readonly instruments = new Map<string, Instrument>(
    DEMO_BROKER_INSTRUMENTS.map(i => [i.instrument_id, i])
  );
  private readonly orders = new Map<string, Order>();
  /** Fills of every account, newest first. */
  private readonly fills: Fill[] = [];
  /** One-way position book per instrument id. */
  private readonly positions = new Map<string, PositionBook>();
  /**
   * Preview token to the canonical JSON of the normalized request it
   * previewed and its expiry (epoch ms).
   */
  private readonly previews = new Map<
    string,
    {canonical: string; expiresAt: number}
  >();
  /**
   * Idempotency key to the canonical JSON of the request first sent with it
   * and the response it got.
   */
  private readonly idempotency = new Map<
    string,
    {canonical: string; response: SubmitIntentResponse}
  >();
  /** Kill switch state per `<scope>:<target id>`. */
  private readonly killSwitches = new Map<string, KillSwitchState>();
  /** Hash-chained audit log, oldest first. */
  private readonly audit: DemoAuditLog;
  /** Publisher of the broker events, shared with `DemoUserStream`. */
  private readonly events = new DemoBrokerEventBus();
  /** State the DEMO risk checks read. */
  private readonly risk: DemoRiskContext;
  private readonly deployments = new Map<string, Deployment>();
  /** Request of each primary order whose bracket is not placed yet. */
  private readonly pendingBrackets = new Map<string, OrderIntentRequest>();
  /** Last number used by `nextId`; one sequence shared by every id kind. */
  private counter = 0;

  /**
   * Creates the DEMO broker.
   * @param options Simulation options; see `DemoBrokerOptions` for defaults.
   */
  constructor(options: DemoBrokerOptions = {}) {
    this.now = options.now ?? Date.now;
    this.schedule =
      options.schedule ?? ((task, delay) => void setTimeout(task, delay));
    this.mark = options.markPrice ?? (id => DEMO_MARKS[id] ?? null);
    this.ackDelayMs = options.ackDelayMs ?? 250;
    this.fillDelayMs = options.fillDelayMs ?? 600;
    this.restingFillDelayMs = options.restingFillDelayMs ?? null;
    this.partialFills = options.partialFills ?? true;
    this.startingEquity = Decimal.parse(options.startingEquity ?? '100000');
    this.accountSpecs = options.liveRehearsal
      ? [...DEMO_ACCOUNTS, DEMO_LIVE_REHEARSAL_ACCOUNT]
      : DEMO_ACCOUNTS;
    for (const spec of this.accountSpecs) {
      this.accountEquity.set(
        spec.accountId,
        spec.accountId === DEMO_ACCOUNT_ID
          ? this.startingEquity
          : Decimal.parse(spec.startingEquity)
      );
    }

    this.audit = new DemoAuditLog(prefix => this.nextId(prefix), this.now);
    this.risk = {
      now: this.now,
      mark: this.mark,
      account: accountId => this.spec(accountId),
      instrument: instrumentId => this.instrument(instrumentId),
      positions: this.positions,
      liveArming: this.liveArming,
      killSwitches: this.killSwitches,
      availableMargin: accountId => this.availableMargin(accountId),
    };
  }

  /**
   * Finds one of this broker's accounts, the rehearsal account included
   * when enabled.
   * @param accountId Account id.
   * @return Spec, or null when the account is unknown.
   */
  private spec(accountId: string): DemoAccountSpec | null {
    return this.accountSpecs.find(a => a.accountId === accountId) ?? null;
  }

  /**
   * Subscribes to broker events (used by `DemoUserStream`).
   * @param listener Called synchronously for every event.
   * @return Function that removes the listener.
   */
  onEvent(listener: (event: DemoBrokerEvent) => void): () => void {
    return this.events.subscribe(listener);
  }

  /**
   * Publishes an event to every listener.
   * @param event Event to publish.
   */
  private emit(event: DemoBrokerEvent): void {
    this.events.publish(event);
  }

  /**
   * Returns a new sequential id.
   * @param prefix Id prefix, such as `demo-ord`.
   * @return `<prefix>-<n>`, with `n` zero-padded to six digits and shared by
   *     every prefix.
   */
  private nextId(prefix: string): string {
    this.counter += 1;
    return `${prefix}-${this.counter.toString().padStart(6, '0')}`;
  }

  /**
   * Looks up an instrument the broker lists.
   * @param instrumentId Instrument id.
   * @return Instrument, or null when the broker does not list it.
   */
  private instrument(instrumentId: string): Instrument | null {
    return this.instruments.get(instrumentId) ?? null;
  }

  /**
   * Rounds a request to the instrument's precision: the quantity down to the
   * lot size, limit and trigger prices to the nearest tick of the ladder.
   * Values that are not decimal strings are left for the risk checks.
   * @param request Order request.
   * @return Normalized copy without a preview token; for an unknown
   *     instrument only the token is removed.
   */
  private normalize(request: OrderIntentRequest): OrderIntentRequest {
    const instrument = this.instrument(request.instrument_id);
    if (!instrument) return {...request, preview_token: null};
    const lot = Decimal.parse(instrument.lot_size);
    const round = (value: string | null | undefined) =>
      value && Decimal.isValid(value)
        ? roundToTick(instrument, Decimal.parse(value)).toString()
        : (value ?? null);
    const qty = Decimal.isValid(request.quantity_base)
      ? Decimal.parse(request.quantity_base).floorToStep(lot).toString()
      : request.quantity_base;
    return {
      ...request,
      quantity_base: qty,
      limit_price: round(request.limit_price),
      trigger_price: round(request.trigger_price),
      preview_token: null,
    };
  }

  /**
   * Evaluates DEMO risk checks for a normalized request.
   * @param request Normalized request.
   * @return The risk decision, notional, fee, margin and reference price
   *     of the DEMO risk engine.
   * @throws `RangeError` when the limit or trigger price is not a decimal
   *     string.
   */
  private evaluate(request: OrderIntentRequest): DemoRiskEvaluation {
    return evaluateRisk(request, this.risk);
  }

  /**
   * Computes an account's available margin: its equity minus the mark value
   * of its open positions (no leverage is applied).
   * @param accountId Account id.
   * @return Available margin in the account currency; positions without a
   *     mark count as zero.
   */
  private availableMargin(accountId: string): Decimal {
    let used = Decimal.zero();
    for (const [id, book] of this.positions) {
      if (book.accountId !== accountId) continue;
      const mark = this.mark(id);
      if (mark) used = used.add(book.qty.abs().mul(Decimal.parse(mark)));
    }
    return this.equity(accountId).sub(used);
  }

  /**
   * Computes an account's equity: starting equity plus realized and
   * unrealized PnL at the mark, minus every fee paid.
   * @param accountId Account id.
   * @return Equity in the account currency.
   */
  private equity(accountId: string): Decimal {
    let equity = this.accountEquity.get(accountId) ?? Decimal.zero();
    for (const [id, book] of this.positions) {
      if (book.accountId !== accountId) continue;
      equity = equity.add(book.realized);
      const mark = this.mark(id);
      if (mark && !book.qty.isZero()) {
        equity = equity.add(Decimal.parse(mark).sub(book.entry).mul(book.qty));
      }
    }
    for (const fill of this.fills) {
      if (fill.account_id === accountId) {
        equity = equity.sub(Decimal.parse(fill.fee));
      }
    }
    return equity;
  }

  /**
   * Lists this broker's accounts.
   * @return Summaries in table order: the USD and TWD paper accounts, the
   *     broker accounts, then the rehearsal account when enabled.
   */
  async listAccounts(): Promise<AccountList> {
    return {
      accounts: this.accountSpecs.map(spec => this.summary(spec.accountId)),
    };
  }

  /**
   * Returns an account's summary.
   * @param accountId Account id.
   * @return Summary; balances are null unless the account is `CONNECTED`.
   * @throws `ApiError` (404 `NOT_FOUND`) when the account is unknown.
   */
  async getAccountSummary(accountId: string): Promise<AccountSummary> {
    if (!this.spec(accountId)) {
      throw apiError(404, 'NOT_FOUND', 'Unknown account.');
    }
    return this.summary(accountId);
  }

  /**
   * Arms manual LIVE orders on an account.
   *
   * Mirrors the engine's `POST /v1/accounts/{account_id}/live-consent`: it
   * refuses paper and unverified accounts and needs the risk
   * acknowledgement, a lifetime of at most `DEMO_LIVE_ARM_MAX_MS` and
   * `DEMO_STEP_UP_CODE`. Grants and refusals of a known account are
   * audited.
   * @param accountId Account id.
   * @param request Step-up code, risk acknowledgement and lifetime in ms
   *     (defaults to `DEMO_LIVE_ARM_MAX_MS`).
   * @return Summary with `live_armed_until_ms`.
   * @throws `ApiError` (404 `NOT_FOUND`) when the account is unknown; (403
   *     `TRADE_MODE_DISABLED`) for a paper account or one not enabled for
   *     LIVE; (422 `VALIDATION_FAILED`) without the acknowledgement or with
   *     a lifetime that is not a whole number of ms in range; (403
   *     `STEP_UP_REQUIRED`) for a wrong step-up code; (403
   *     `LIVE_TRADING_DISABLED`) when the account's adapter cannot trade.
   */
  async grantAccountLiveConsent(
    accountId: string,
    request: AccountLiveConsentRequest
  ): Promise<AccountSummary> {
    const spec = this.spec(accountId);
    if (!spec) throw apiError(404, 'NOT_FOUND', 'Unknown account.');
    const duration = request.duration_ms ?? DEMO_LIVE_ARM_MAX_MS;
    const ack: unknown = request.acknowledge_risk;
    let problem: ApiError | null = null;
    if (spec.venue === 'mock') {
      problem = apiError(
        403,
        'TRADE_MODE_DISABLED',
        'Paper accounts never trade LIVE; arm a verified venue or broker account.'
      );
    } else if (!spec.modes.includes('LIVE')) {
      problem = apiError(
        403,
        'TRADE_MODE_DISABLED',
        'This account is not enabled for LIVE; verify the account first.'
      );
    } else if (ack !== true) {
      problem = apiError(
        422,
        'VALIDATION_FAILED',
        'Risk acknowledgement is required.'
      );
    } else if (
      !Number.isInteger(duration) ||
      duration <= 0 ||
      duration > DEMO_LIVE_ARM_MAX_MS
    ) {
      problem = apiError(
        422,
        'VALIDATION_FAILED',
        `Live arming lasts at most ${DEMO_LIVE_ARM_MAX_MS / 3_600_000} hours.`
      );
    } else if (request.step_up_code.trim() !== DEMO_STEP_UP_CODE) {
      problem = apiError(
        403,
        'STEP_UP_REQUIRED',
        'Step-up verification failed.'
      );
    } else if (spec.capabilities.status !== 'AVAILABLE') {
      problem = apiError(
        403,
        'LIVE_TRADING_DISABLED',
        `${spec.label} trading is ${spec.capabilities.status}.`
      );
    }
    if (problem) {
      this.audit.record(
        'live_arming.denied',
        'account',
        accountId,
        {code: problem.body.code, reason: problem.body.message},
        accountId
      );
      throw problem;
    }
    const now = this.now();
    const arming: LiveArming = {grantedAtMs: now, expiresAtMs: now + duration};
    this.liveArming.set(accountId, arming);
    this.audit.record(
      'live_arming.granted',
      'account',
      accountId,
      {
        granted_at_ms: arming.grantedAtMs,
        expires_at_ms: arming.expiresAtMs,
        granted_by: DEMO_USER_ID,
        acknowledge_risk: true,
      },
      accountId
    );
    const summary = this.summary(accountId);
    this.emit({type: 'account.updated', payload: summary});
    return summary;
  }

  /**
   * Disarms LIVE on an account (engine `DELETE .../live-consent`).
   *
   * Idempotent; every call on a known account is audited.
   * @param accountId Account id.
   * @return Summary with `live_armed_until_ms` null.
   * @throws `ApiError` (404 `NOT_FOUND`) when the account is unknown.
   */
  async revokeAccountLiveConsent(accountId: string): Promise<AccountSummary> {
    if (!this.spec(accountId)) {
      throw apiError(404, 'NOT_FOUND', 'Unknown account.');
    }
    const until = armedUntil(accountId, this.liveArming, this.now);
    this.liveArming.delete(accountId);
    this.audit.record(
      'live_arming.revoked',
      'account',
      accountId,
      {was_armed_until_ms: until, revoked_by: DEMO_USER_ID},
      accountId
    );
    const summary = this.summary(accountId);
    this.emit({type: 'account.updated', payload: summary});
    return summary;
  }

  /**
   * Builds an account summary.
   * @param accountId Account id (defaults to the USD paper account; an
   *     unknown id also falls back to it).
   * @return Summary; balances are null unless the account is `CONNECTED`.
   * @throws `ApiError` (404 `NOT_FOUND`) only if the DEMO account table is
   *     empty.
   */
  private summary(accountId: string = DEMO_ACCOUNT_ID): AccountSummary {
    const spec = this.spec(accountId) ?? DEMO_ACCOUNTS[0];
    if (!spec) throw apiError(404, 'NOT_FOUND', 'Unknown account.');
    const connected = spec.status === 'CONNECTED';
    return {
      account_id: spec.accountId,
      tenant_id: DEMO_TENANT_ID,
      venue: spec.venue,
      label: spec.label,
      status: spec.status,
      modes: [...spec.modes],
      equity: connected ? this.equity(spec.accountId).toFixed(2) : null,
      available_margin: connected
        ? this.availableMargin(spec.accountId).toFixed(2)
        : null,
      currency: spec.currency,
      settled_cash: connected
        ? this.availableMargin(spec.accountId).toFixed(2)
        : null,
      unsettled_cash: connected ? '0.00' : null,
      positions: this.positionList().filter(
        p => p.account_id === spec.accountId
      ),
      open_orders: [...this.orders.values()].filter(
        o => !TERMINAL.has(o.state) && o.account_id === spec.accountId
      ),
      capabilities: spec.capabilities,
      health: spec.health,
      stale: false,
      last_sync_ms: connected ? this.now() : null,
      live_armed_until_ms: armedUntil(
        spec.accountId,
        this.liveArming,
        this.now
      ),
    };
  }

  /**
   * Previews an order: normalizes it, runs the risk checks and issues a
   * preview token valid for `PREVIEW_TTL_MS`.
   * @param request Order draft.
   * @return Preview; `allowed` is false when a check fails (failed checks do
   *     not reject). Best bid and ask are the mark.
   * @throws `RangeError` when the limit or trigger price is not a decimal
   *     string.
   */
  async previewOrder(request: OrderIntentRequest): Promise<OrderPreview> {
    const normalized = this.normalize(request);
    const {risk, notional, fee, margin} = this.evaluate(normalized);
    const token = this.nextId('demo-preview');
    const expiresAt = this.now() + PREVIEW_TTL_MS;
    this.previews.set(token, {canonical: canonicalJson(normalized), expiresAt});
    const mark = this.mark(request.instrument_id);
    const warnings = ['DEMO simulation: no order reaches a venue.'];
    if (normalized.quantity_base !== request.quantity_base) {
      warnings.push(`Quantity rounded down to ${normalized.quantity_base}.`);
    }
    return {
      allowed: risk.decision === 'ALLOW',
      normalized,
      notional: notional.toFixed(2),
      estimated_fee: fee.toFixed(4),
      estimated_slippage_pct: request.order_type === 'market' ? '0.02' : null,
      margin_required: margin.toFixed(2),
      mark_price: mark,
      best_bid: mark,
      best_ask: mark,
      risk,
      warnings,
      preview_token: token,
      expires_at_ms: expiresAt,
      protection: {
        native_stop_loss: true,
        native_take_profit: true,
        note: 'DEMO: protective orders are simulated in your browser and do not exist at any venue.',
      },
    };
  }

  /**
   * Submits an intent with idempotency.
   *
   * A repeated key with the same request replays the first response. An
   * allowed intent creates the primary order; a blocked or rejected one is
   * audited and returns no orders.
   * @param request Intent request; a `preview_token`, when set, must be
   *     unexpired and match the normalized request.
   * @param idempotencyKey Client key that makes retries safe.
   * @return Submission result; `replayed` is true for a repeated key.
   * @throws `ApiError` (409 `IDEMPOTENCY_CONFLICT`) when the key was used for
   *     a different request; (409 `PREVIEW_EXPIRED`) when the preview token
   *     is unknown or expired; (409 `PREVIEW_REQUIRED`) when the order
   *     changed after its preview.
   * @throws `RangeError` when the limit or trigger price is not a decimal
   *     string.
   */
  async submitIntent(
    request: OrderIntentRequest,
    idempotencyKey: string
  ): Promise<SubmitIntentResponse> {
    const canonical = canonicalJson(request);
    const existing = this.idempotency.get(idempotencyKey);
    if (existing) {
      if (existing.canonical !== canonical) {
        throw new ApiError(409, {
          code: 'IDEMPOTENCY_CONFLICT',
          message:
            'This idempotency key was already used for a different order.',
          trace_id: 'demo',
          retryable: false,
          field_errors: [],
        });
      }
      return {...existing.response, replayed: true};
    }
    const normalized = this.normalize(request);
    if (request.preview_token) {
      const preview = this.previews.get(request.preview_token);
      if (!preview || this.now() >= preview.expiresAt) {
        throw apiError(
          409,
          'PREVIEW_EXPIRED',
          'The preview expired. Preview the order again.'
        );
      }
      if (preview.canonical !== canonicalJson(normalized)) {
        throw apiError(
          409,
          'PREVIEW_REQUIRED',
          'The order changed after the preview. Preview it again.'
        );
      }
    }
    const {risk} = this.evaluate(normalized);
    const intent: OrderIntent = {
      intent_id: this.nextId('demo-intent'),
      tenant_id: DEMO_TENANT_ID,
      user_id: DEMO_USER_ID,
      idempotency_key: idempotencyKey,
      client_order_id: this.nextId('demo-cl'),
      created_at_ms: this.now(),
      request,
    };
    const orders: Order[] = [];
    if (risk.decision === 'ALLOW') {
      const order = this.createOrder(intent, normalized, 'PRIMARY', null);
      orders.push(order);
      this.audit.record('order.submit', 'order', order.order_id, {
        intent_id: intent.intent_id,
        mode: normalized.mode,
      });
    } else {
      this.audit.record('order.blocked', 'intent', intent.intent_id, {
        decision: risk.decision,
      });
    }
    const response: SubmitIntentResponse = {
      intent,
      risk,
      orders,
      replayed: false,
    };
    this.idempotency.set(idempotencyKey, {canonical, response});
    return response;
  }

  /**
   * Creates an order and schedules its simulated lifecycle.
   * @param intent Intent the order belongs to.
   * @param request Normalized request.
   * @param role Order role: a `PRIMARY` order starts `SUBMITTING` and is
   *     acknowledged after `ackDelayMs`; bracket children start
   *     `ACKNOWLEDGED`.
   * @param parentId Parent order id of a bracket child, null for a primary
   *     order.
   * @return Order snapshot.
   */
  private createOrder(
    intent: OrderIntent,
    request: OrderIntentRequest,
    role: Order['role'],
    parentId: string | null
  ): Order {
    const now = this.now();
    const order: Order = {
      order_id: this.nextId('demo-ord'),
      intent_id: intent.intent_id,
      tenant_id: DEMO_TENANT_ID,
      account_id: request.account_id,
      instrument_id: request.instrument_id,
      client_order_id:
        role === 'PRIMARY' ? intent.client_order_id : this.nextId('demo-cl'),
      exchange_order_id: null,
      parent_order_id: parentId,
      mode: request.mode,
      role,
      side: request.side,
      order_type: request.order_type,
      time_in_force: request.time_in_force,
      quantity_base: request.quantity_base,
      filled_base: '0',
      avg_fill_price: null,
      limit_price: request.limit_price ?? null,
      trigger_price: request.trigger_price ?? null,
      reduce_only: request.reduce_only,
      state: role === 'PRIMARY' ? 'SUBMITTING' : 'ACKNOWLEDGED',
      state_reason: null,
      strategy_version_id: request.strategy_version_id ?? null,
      signal_id: request.signal_id ?? null,
      created_at_ms: now,
      updated_at_ms: now,
      version: 0,
    };
    this.orders.set(order.order_id, order);
    this.emit({type: 'order.updated', payload: order});
    if (role === 'PRIMARY') {
      // Kept until the order fills completely, when `placeBracket` reads it.
      this.pendingBrackets.set(order.order_id, request);
      this.schedule(
        () => void this.acknowledge(order.order_id),
        this.ackDelayMs
      );
    }
    return order;
  }

  /**
   * Updates an order and publishes the change.
   * @param orderId Order id.
   * @param patch Fields to change; `updated_at_ms` and `version` are set
   *     here.
   * @return Updated order, or null when the order is unknown.
   */
  private update(orderId: string, patch: Partial<Order>): Order | null {
    const current = this.orders.get(orderId);
    if (!current) return null;
    const next: Order = {
      ...current,
      ...patch,
      updated_at_ms: this.now(),
      version: current.version + 1,
    };
    this.orders.set(orderId, next);
    this.emit({type: 'order.updated', payload: next});
    return next;
  }

  /**
   * Simulates the venue acknowledgement of a submitted order, then tries to
   * fill it. Does nothing once the order has left `SUBMITTING`.
   * @param orderId Order id.
   */
  private acknowledge(orderId: string): void {
    const order = this.orders.get(orderId);
    if (!order || order.state !== 'SUBMITTING') return;
    this.update(orderId, {
      state: 'ACKNOWLEDGED',
      exchange_order_id: `demo-x-${orderId}`,
    });
    this.tryFill(orderId);
  }

  /**
   * Fills the order if it is marketable, otherwise leaves it resting.
   *
   * Prices, timing and the resting fill follow the fill model described on
   * the class. Does nothing unless the order is working (`ACKNOWLEDGED` or
   * `PARTIALLY_FILLED`) and a mark is known.
   * @param orderId Order id.
   */
  private tryFill(orderId: string): void {
    const order = this.orders.get(orderId);
    if (
      !order ||
      (order.state !== 'ACKNOWLEDGED' && order.state !== 'PARTIALLY_FILLED')
    ) {
      return;
    }
    const markText = this.mark(order.instrument_id);
    if (!markText) return;
    const mark = Decimal.parse(markText);
    const buy = order.side === 'buy';
    let price: Decimal | null = null;
    if (order.order_type === 'market') {
      price = buy
        ? mark.mul(Decimal.parse('1').add(SLIPPAGE))
        : mark.mul(Decimal.parse('1').sub(SLIPPAGE));
    } else if (order.order_type === 'limit' && order.limit_price) {
      const limit = Decimal.parse(order.limit_price);
      const marketable = buy ? limit.cmp(mark) >= 0 : limit.cmp(mark) <= 0;
      // A marketable limit fills at the better of its limit and the mark.
      if (marketable) {
        price = buy
          ? mark.cmp(limit) < 0
            ? mark
            : limit
          : mark.cmp(limit) > 0
            ? mark
            : limit;
      }
    } else if (order.trigger_price) {
      const trigger = Decimal.parse(order.trigger_price);
      if (buy ? mark.cmp(trigger) >= 0 : mark.cmp(trigger) <= 0) price = mark;
    }
    if (!price) {
      if (this.restingFillDelayMs !== null && order.role === 'PRIMARY') {
        const restingPrice = order.limit_price ?? order.trigger_price;
        // The order may be canceled or filled before the timer fires, so
        // the task re-reads it and fills only what is still open.
        this.schedule(() => {
          const latest = this.orders.get(orderId);
          if (
            latest &&
            restingPrice &&
            (latest.state === 'ACKNOWLEDGED' ||
              latest.state === 'PARTIALLY_FILLED')
          ) {
            this.applyFill(
              orderId,
              Decimal.parse(latest.quantity_base).sub(
                Decimal.parse(latest.filled_base)
              ),
              Decimal.parse(restingPrice),
              'maker'
            );
          }
        }, this.restingFillDelayMs);
      }
      return;
    }
    const instrument = this.instrument(order.instrument_id);
    const tick = tickAt(instrument, price);
    const lot = Decimal.parse(instrument?.lot_size ?? '0.001');
    const fillPrice = price.roundToStep(tick);
    const remaining = Decimal.parse(order.quantity_base).sub(
      Decimal.parse(order.filled_base)
    );
    const liquidity = order.order_type === 'market' ? 'taker' : 'maker';
    const first =
      this.partialFills && order.state === 'ACKNOWLEDGED'
        ? remaining.div(Decimal.parse('2')).floorToStep(lot)
        : remaining;
    // Each scheduled part re-reads the order: the second part fills whatever
    // is still open, and `applyFill` skips an order canceled in between.
    if (first.isZero() || first.eq(remaining)) {
      this.schedule(
        () => void this.applyFill(orderId, remaining, fillPrice, liquidity),
        this.fillDelayMs
      );
      return;
    }
    this.schedule(() => {
      this.applyFill(orderId, first, fillPrice, liquidity);
      this.schedule(() => {
        const latest = this.orders.get(orderId);
        if (!latest) return;
        this.applyFill(
          orderId,
          Decimal.parse(latest.quantity_base).sub(
            Decimal.parse(latest.filled_base)
          ),
          fillPrice,
          liquidity
        );
      }, this.fillDelayMs);
    }, this.fillDelayMs);
  }

  /**
   * Books one fill on an order and its position.
   *
   * Clamps a reduce-only quantity to the position, charges the fee, updates
   * the order's filled quantity, average price and state, nets the position
   * and places the bracket once a primary order is complete. Does nothing
   * unless the order is still working.
   * @param orderId Order id.
   * @param quantity Fill quantity in base units, before the reduce-only
   *     clamp.
   * @param price Fill price in the quote currency, already on the tick
   *     ladder.
   * @param liquidity `taker` pays `TAKER_FEE`, `maker` pays `MAKER_FEE`.
   */
  private applyFill(
    orderId: string,
    quantity: Decimal,
    price: Decimal,
    liquidity: 'maker' | 'taker'
  ): void {
    const order = this.orders.get(orderId);
    if (
      !order ||
      (order.state !== 'ACKNOWLEDGED' && order.state !== 'PARTIALLY_FILLED')
    ) {
      return;
    }
    let qty = quantity;
    const book = this.positions.get(order.instrument_id) ?? {
      accountId: order.account_id,
      qty: Decimal.zero(),
      entry: Decimal.zero(),
      realized: Decimal.zero(),
    };
    if (order.reduce_only) {
      const reduces =
        !book.qty.isZero() &&
        (order.side === 'sell'
          ? !book.qty.isNegative()
          : book.qty.isNegative());
      if (!reduces) {
        this.update(orderId, {
          state: 'CANCELED',
          state_reason: 'Nothing left to reduce.',
        });
        return;
      }
      if (qty.cmp(book.qty.abs()) > 0) qty = book.qty.abs();
    }
    if (qty.isZero() || qty.isNegative()) return;
    const filledBefore = Decimal.parse(order.filled_base);
    const filled = filledBefore.add(qty);
    const avgBefore = order.avg_fill_price
      ? Decimal.parse(order.avg_fill_price)
      : Decimal.zero();
    const avg = avgBefore.mul(filledBefore).add(price.mul(qty)).div(filled);
    const fee = qty
      .mul(price)
      .mul(liquidity === 'taker' ? TAKER_FEE : MAKER_FEE);
    const fill: Fill = {
      fill_id: this.nextId('demo-fill'),
      order_id: orderId,
      account_id: order.account_id,
      instrument_id: order.instrument_id,
      exchange_fill_id: this.nextId('demo-xfill'),
      side: order.side,
      price: price.toString(),
      quantity_base: qty.toString(),
      fee: fee.toFixed(6),
      fee_asset: this.spec(order.account_id)?.currency ?? 'USD',
      liquidity,
      ts_ms: this.now(),
      mode: order.mode,
    };
    this.fills.unshift(fill);
    this.emit({type: 'fill.created', payload: fill});
    const complete = filled.cmp(Decimal.parse(order.quantity_base)) >= 0;
    // A reduce-only order that flattens the position before its full size
    // filled has nothing left to reduce: the remainder is canceled, as
    // venues do, instead of pretending the whole quantity filled.
    const flattened = order.reduce_only && qty.cmp(book.qty.abs()) >= 0;
    const instrument = this.instrument(order.instrument_id);
    const tick = Decimal.parse(instrument?.tick_size ?? '0.01');
    // The average of fills at different ticks lies between ticks: keep
    // three more decimals than the tick.
    this.update(orderId, {
      filled_base: filled.toString(),
      avg_fill_price: avg
        .roundToStep(tick.div(Decimal.parse('1000')))
        .toString(),
      state: complete ? 'FILLED' : flattened ? 'CANCELED' : 'PARTIALLY_FILLED',
      state_reason:
        !complete && flattened
          ? 'Remaining reduce-only quantity canceled: the position is flat.'
          : (order.state_reason ?? null),
    });
    this.applyToPosition(order, qty, price, book);
    if (complete && order.role === 'PRIMARY') this.placeBracket(orderId);
  }

  /**
   * Nets a fill into the instrument's one-way position, then publishes the
   * position and the account.
   *
   * A same-side fill averages the entry by quantity. An opposite-side fill
   * realizes PnL on the closed quantity; crossing through flat reopens the
   * position at the fill price, and going flat cancels the bracket
   * children.
   * @param order Order the fill belongs to.
   * @param qty Fill quantity in base units (positive).
   * @param price Fill price in the quote currency.
   * @param book Position book before the fill.
   */
  private applyToPosition(
    order: Order,
    qty: Decimal,
    price: Decimal,
    book: PositionBook
  ): void {
    const signed = order.side === 'buy' ? qty : Decimal.zero().sub(qty);
    // A flat book is re-opened by whichever account trades next.
    const next: PositionBook = {
      ...book,
      accountId: book.qty.isZero() ? order.account_id : book.accountId,
    };
    const sameSide =
      book.qty.isZero() || book.qty.isNegative() === signed.isNegative();
    if (sameSide) {
      const total = book.qty.add(signed);
      next.entry = book.qty.isZero()
        ? price
        : book.entry.mul(book.qty.abs()).add(price.mul(qty)).div(total.abs());
      next.qty = total;
    } else {
      const closing = qty.cmp(book.qty.abs()) <= 0 ? qty : book.qty.abs();
      const pnlPerUnit = book.qty.isNegative()
        ? book.entry.sub(price)
        : price.sub(book.entry);
      next.realized = book.realized.add(pnlPerUnit.mul(closing));
      next.qty = book.qty.add(signed);
      if (next.qty.isZero()) next.entry = Decimal.zero();
      else if (next.qty.isNegative() !== book.qty.isNegative()) {
        next.entry = price;
      }
    }
    this.positions.set(order.instrument_id, next);
    const position = this.toPosition(order.instrument_id, next);
    this.emit({type: 'position.updated', payload: position});
    if (next.qty.isZero()) this.cancelChildren(order.instrument_id);
    this.emit({type: 'account.updated', payload: this.summary(book.accountId)});
  }

  /**
   * Places the stop-loss and take-profit children of a completely filled
   * primary order.
   *
   * Each child is a reduce-only GTC order on the exit side for the filled
   * quantity: one stop-market order at the stop-loss trigger and one limit
   * order per take-profit level. Does nothing without a bracket.
   * @param orderId Primary order id.
   */
  private placeBracket(orderId: string): void {
    const request = this.pendingBrackets.get(orderId);
    this.pendingBrackets.delete(orderId);
    const parent = this.orders.get(orderId);
    if (!request?.bracket || !parent) return;
    const exitSide: OrderIntentRequest['side'] =
      parent.side === 'buy' ? 'sell' : 'buy';
    const intent: OrderIntent = {
      intent_id: parent.intent_id,
      tenant_id: DEMO_TENANT_ID,
      user_id: DEMO_USER_ID,
      idempotency_key: `${parent.intent_id}:bracket`,
      client_order_id: parent.client_order_id,
      created_at_ms: this.now(),
      request,
    };
    const base: OrderIntentRequest = {
      ...request,
      side: exitSide,
      reduce_only: true,
      position_effect: 'close',
      bracket: null,
      quantity_base: parent.filled_base,
    };
    if (request.bracket.stop_loss) {
      this.createOrder(
        intent,
        {
          ...base,
          order_type: 'stop_market',
          trigger_price: request.bracket.stop_loss.trigger,
          trigger_basis: request.bracket.stop_loss.basis,
          limit_price: null,
          time_in_force: 'GTC',
        },
        'STOP_LOSS',
        orderId
      );
    }
    for (const tp of request.bracket.take_profit ?? []) {
      this.createOrder(
        intent,
        {
          ...base,
          order_type: 'limit',
          limit_price: tp.trigger,
          trigger_price: null,
          time_in_force: 'GTC',
        },
        'TAKE_PROFIT',
        orderId
      );
    }
  }

  /**
   * Cancels the working bracket children of an instrument whose position
   * went flat.
   * @param instrumentId Instrument id.
   */
  private cancelChildren(instrumentId: string): void {
    for (const order of this.orders.values()) {
      if (
        order.instrument_id === instrumentId &&
        order.role !== 'PRIMARY' &&
        !TERMINAL.has(order.state)
      ) {
        this.update(order.order_id, {
          state: 'CANCELED',
          state_reason: 'Position closed.',
        });
      }
    }
  }

  /**
   * Converts a position book to the contract shape.
   *
   * Unrealized PnL and margin use the current mark (null without one). The
   * liquidation price is synthetic: half the entry for longs, 1.5 times it
   * for shorts, null for cash securities.
   * @param instrumentId Instrument the book belongs to.
   * @param book Position book.
   * @return Contract position; `mode` is LIVE when the owning account offers
   *     LIVE, else PAPER.
   */
  private toPosition(instrumentId: string, book: PositionBook): Position {
    const mark = this.mark(instrumentId);
    const side = book.qty.isZero()
      ? 'flat'
      : book.qty.isNegative()
        ? 'short'
        : 'long';
    const unrealized =
      mark && !book.qty.isZero()
        ? Decimal.parse(mark).sub(book.entry).mul(book.qty).toFixed(2)
        : null;
    const instrument = this.instrument(instrumentId);
    const tick = Decimal.parse(instrument?.tick_size ?? '0.01');
    const liquidation =
      book.qty.isZero() || isSecurity(instrument)
        ? null
        : (book.qty.isNegative()
            ? book.entry.mul(Decimal.parse('1.5'))
            : book.entry.mul(Decimal.parse('0.5'))
          )
            .roundToStep(tick)
            .toString();
    return {
      position_id: `demo-pos-${instrumentId}`,
      account_id: book.accountId,
      instrument_id: instrumentId,
      side,
      quantity_base: book.qty.abs().toString(),
      entry_price: book.qty.isZero()
        ? null
        : book.entry.roundToStep(tick.div(Decimal.parse('1000'))).toString(),
      mark_price: mark,
      unrealized_pnl: unrealized,
      realized_pnl: book.realized.toFixed(2),
      liquidation_price: liquidation,
      margin: mark ? book.qty.abs().mul(Decimal.parse(mark)).toFixed(2) : null,
      leverage: '1',
      funding_accrued: '0',
      mode: this.spec(book.accountId)?.modes.includes('LIVE')
        ? 'LIVE'
        : 'PAPER',
      stale: false,
      as_of_ms: this.now(),
    };
  }

  /**
   * Lists the non-flat positions of every account.
   * @return Positions.
   */
  private positionList(): Position[] {
    return [...this.positions.entries()]
      .filter(([, book]) => !book.qty.isZero())
      .map(([id, book]) => this.toPosition(id, book));
  }

  /**
   * Lists orders.
   * @param accountId Account to keep; every account when omitted.
   * @param states States to keep; every state when omitted.
   * @return Orders, newest first (equal times by descending order id).
   */
  async listOrders(
    accountId?: string,
    states?: readonly OrderState[]
  ): Promise<OrderList> {
    const orders = [...this.orders.values()]
      .filter(
        o =>
          (!accountId || o.account_id === accountId) &&
          (!states || states.includes(o.state))
      )
      .sort(
        (a, b) =>
          b.created_at_ms - a.created_at_ms ||
          b.order_id.localeCompare(a.order_id)
      );
    return {orders};
  }

  /**
   * Requests cancellation of an order.
   *
   * The order becomes `CANCELED` after `ackDelayMs`; fills scheduled before
   * then are dropped, because only working orders take fills.
   * @param orderId Order id.
   * @return Order in `CANCEL_PENDING`.
   * @throws `ApiError` (404 `NOT_FOUND`) when the order is unknown; (409
   *     `CONFLICT`) when it is already terminal; (409 `ORDER_UNKNOWN`) while
   *     its state is being reconciled.
   */
  async cancelOrder(orderId: string): Promise<Order> {
    const order = this.orders.get(orderId);
    if (!order) throw apiError(404, 'NOT_FOUND', 'Order not found.');
    if (TERMINAL.has(order.state)) {
      throw apiError(
        409,
        'CONFLICT',
        `The order is already ${order.state.toLowerCase()}.`
      );
    }
    if (order.state === 'UNKNOWN_RECONCILING') {
      throw apiError(
        409,
        'ORDER_UNKNOWN',
        'The order state is being reconciled.'
      );
    }
    const pending = this.update(orderId, {state: 'CANCEL_PENDING'});
    this.audit.record('order.cancel', 'order', orderId, {});
    this.schedule(() => {
      const latest = this.orders.get(orderId);
      if (latest?.state === 'CANCEL_PENDING') {
        this.update(orderId, {
          state: 'CANCELED',
          state_reason: 'Canceled by you.',
        });
      }
    }, this.ackDelayMs);
    return pending ?? order;
  }

  /**
   * Amends price or quantity with optimistic concurrency.
   *
   * New prices are rounded to the nearest tick of the instrument's ladder,
   * like new orders, and the quantity is floored to the lot size; the order
   * is then checked for a fill again.
   * @param orderId Order id.
   * @param request Amendment; `expected_version`, when set, must equal the
   *     order's current version.
   * @return Updated order, as it was before the fill check.
   * @throws `ApiError` (404 `NOT_FOUND`) when the order is unknown; (409
   *     `CONFLICT`) when it is not working or its version changed; (403
   *     `LIVE_NOT_ARMED`) for a LIVE order that is not reduce-only while the
   *     account is disarmed; (422 `INVALID_LOT_SIZE`) when the new quantity
   *     does not exceed the filled quantity.
   * @throws `RangeError` when a new price or quantity is not a decimal
   *     string.
   */
  async amendOrder(orderId: string, request: AmendRequest): Promise<Order> {
    const order = this.orders.get(orderId);
    if (!order) throw apiError(404, 'NOT_FOUND', 'Order not found.');
    if (order.state !== 'ACKNOWLEDGED' && order.state !== 'PARTIALLY_FILLED') {
      throw apiError(409, 'CONFLICT', 'Only working orders can be amended.');
    }
    if (
      request.expected_version !== undefined &&
      request.expected_version !== order.version
    ) {
      throw apiError(
        409,
        'CONFLICT',
        'The order changed since you last saw it. Review it and try again.'
      );
    }
    if (
      order.mode === 'LIVE' &&
      !order.reduce_only &&
      armedUntil(order.account_id, this.liveArming, this.now) === null
    ) {
      throw apiError(
        403,
        'LIVE_NOT_ARMED',
        'Live trading is not armed for this account. Arm it with your step-up code first.'
      );
    }
    const instrument = this.instrument(order.instrument_id);
    const lot = Decimal.parse(instrument?.lot_size ?? '0.001');
    const patch: Partial<Order> = {};
    if (request.limit_price) {
      patch.limit_price = roundToTick(
        instrument,
        Decimal.parse(request.limit_price)
      ).toString();
    }
    if (request.trigger_price) {
      patch.trigger_price = roundToTick(
        instrument,
        Decimal.parse(request.trigger_price)
      ).toString();
    }
    if (request.quantity_base) {
      const qty = Decimal.parse(request.quantity_base).floorToStep(lot);
      if (qty.cmp(Decimal.parse(order.filled_base)) <= 0) {
        throw apiError(
          422,
          'INVALID_LOT_SIZE',
          'New quantity must exceed the filled quantity.'
        );
      }
      patch.quantity_base = qty.toString();
    }
    const updated = this.update(orderId, patch) ?? order;
    this.audit.record('order.amend', 'order', orderId, {...patch});
    this.tryFill(orderId);
    return updated;
  }

  /**
   * Lists non-flat positions.
   * @param accountId Account to keep; every account when omitted.
   * @return Positions.
   */
  async listPositions(accountId?: string): Promise<PositionList> {
    return {
      positions: this.positionList().filter(
        p => !accountId || p.account_id === accountId
      ),
    };
  }

  /**
   * Lists fills.
   * @param accountId Account to keep; every account when omitted.
   * @return Fills, newest first.
   */
  async listFills(accountId?: string): Promise<FillList> {
    return {
      fills: this.fills.filter(f => !accountId || f.account_id === accountId),
    };
  }

  /**
   * Builds the reduce-only request that closes part of a position.
   * @param positionId Position id.
   * @param request Close request; the closed quantity is the position times
   *     `fraction`, floored to the lot size.
   * @return Intent request.
   * @throws `ApiError` (404 `NOT_FOUND`) when the position is unknown or flat,
   *     or (422 `VALIDATION_FAILED`) when the fraction is zero or less, or
   *     above 1.
   * @throws `RangeError` when the fraction is not a decimal string.
   */
  private closeRequest(
    positionId: string,
    request: ClosePositionRequest
  ): OrderIntentRequest {
    const position = this.positionList().find(
      p => p.position_id === positionId
    );
    if (!position) {
      throw apiError(404, 'NOT_FOUND', 'Position not found or already flat.');
    }
    const instrument = this.instrument(position.instrument_id);
    const lot = Decimal.parse(instrument?.lot_size ?? '0.001');
    const fraction = Decimal.parse(request.fraction);
    if (
      fraction.cmp(Decimal.zero()) <= 0 ||
      fraction.cmp(Decimal.parse('1')) > 0
    ) {
      throw apiError(
        422,
        'VALIDATION_FAILED',
        'Fraction must be between 0 and 1.'
      );
    }
    return {
      account_id: position.account_id,
      instrument_id: position.instrument_id,
      side: position.side === 'long' ? 'sell' : 'buy',
      position_effect: 'close',
      order_type: request.order_type,
      quantity_base: Decimal.parse(position.quantity_base)
        .mul(fraction)
        .floorToStep(lot)
        .toString(),
      limit_price:
        request.order_type === 'limit' ? (request.limit_price ?? null) : null,
      trigger_price: null,
      trigger_basis: null,
      time_in_force: request.order_type === 'market' ? 'IOC' : 'GTC',
      reduce_only: true,
      margin_mode: 'isolated',
      leverage: null,
      bracket: null,
      mode: position.mode,
      source: 'MANUAL_TICKET',
      strategy_version_id: null,
      signal_id: null,
      expires_at_ms: null,
      preview_token: request.preview_token ?? null,
    };
  }

  /**
   * Previews a reduce-only close of part of a position.
   * @param positionId Position id (`demo-pos-<instrument id>`).
   * @param request Close request.
   * @return Preview of the reduce-only order.
   * @throws `ApiError` (404 `NOT_FOUND`) when the position is unknown or
   *     flat; (422 `VALIDATION_FAILED`) when the fraction is zero or less,
   *     or above 1.
   * @throws `RangeError` when the fraction or limit price is not a decimal
   *     string.
   */
  async closePositionPreview(
    positionId: string,
    request: ClosePositionRequest
  ): Promise<OrderPreview> {
    return this.previewOrder(this.closeRequest(positionId, request));
  }

  /**
   * Submits a reduce-only order that closes part of a position.
   * @param positionId Position id (`demo-pos-<instrument id>`).
   * @param request Close request, with the token of its preview.
   * @param idempotencyKey Client key that makes retries safe.
   * @return Submission result.
   * @throws `ApiError` (404 `NOT_FOUND`) when the position is unknown or
   *     flat; (422 `VALIDATION_FAILED`) when the fraction is zero or less,
   *     or above 1; and the 409 errors of `submitIntent`.
   * @throws `RangeError` when the fraction or limit price is not a decimal
   *     string.
   */
  async closePosition(
    positionId: string,
    request: ClosePositionRequest,
    idempotencyKey: string
  ): Promise<SubmitIntentResponse> {
    return this.submitIntent(
      this.closeRequest(positionId, request),
      idempotencyKey
    );
  }

  /**
   * Lists the kill switches set so far.
   * @return States, engaged or released.
   */
  async getKillSwitches(): Promise<KillSwitchList> {
    return {switches: [...this.killSwitches.values()]};
  }

  /**
   * Engages or releases a kill switch.
   *
   * Engaging can also cancel the open orders in scope and flatten the
   * positions of a global or account scope with `EMERGENCY` market closes.
   * @param request Scope, target, reason and what to do on engage.
   * @return New state of the switch.
   * @throws `ApiError` (422 `VALIDATION_FAILED`) when the reason is blank.
   */
  async setKillSwitch(request: KillSwitchRequest): Promise<KillSwitchState> {
    if (!request.reason.trim()) {
      throw apiError(422, 'VALIDATION_FAILED', 'A reason is required.');
    }
    const state: KillSwitchState = {
      scope: request.scope,
      target_id: request.target_id ?? null,
      engaged: request.engage,
      cancel_open_orders: request.engage && request.cancel_open_orders,
      flatten_positions: request.engage && request.flatten_positions,
      reason: request.reason,
      actor: DEMO_USER_ID,
      changed_at_ms: this.now(),
    };
    // One state per scope and target: a release replaces the engaged state.
    this.killSwitches.set(`${request.scope}:${request.target_id ?? ''}`, state);
    this.audit.record(
      request.engage ? 'kill_switch.engage' : 'kill_switch.release',
      'kill_switch',
      request.scope,
      {...state}
    );
    this.emit({type: 'risk.kill_switch', payload: state});
    if (state.engaged && state.cancel_open_orders) {
      for (const order of this.orders.values()) {
        if (
          !TERMINAL.has(order.state) &&
          this.inScope(
            state,
            order.account_id,
            order.strategy_version_id ?? null
          )
        ) {
          this.update(order.order_id, {
            state: 'CANCELED',
            state_reason: 'Canceled by kill switch.',
          });
        }
      }
    }
    if (state.engaged && state.flatten_positions) {
      for (const position of this.positionList()) {
        if (!this.inScope(state, position.account_id, null)) continue;
        await this.submitIntent(
          {
            ...this.closeRequest(position.position_id, {
              fraction: '1',
              order_type: 'market',
            }),
            source: 'EMERGENCY',
          },
          this.nextId('demo-flatten')
        );
      }
    }
    return state;
  }

  /**
   * Returns whether an entity is covered by a kill switch scope.
   * @param state Kill switch.
   * @param accountId Account of the entity.
   * @param strategyVersionId Strategy version of the entity, or null (never
   *     in a strategy scope).
   * @return True when covered.
   */
  private inScope(
    state: KillSwitchState,
    accountId: string,
    strategyVersionId: string | null
  ): boolean {
    if (state.scope === 'GLOBAL') return true;
    if (state.scope === 'ACCOUNT') return state.target_id === accountId;
    return strategyVersionId !== null && state.target_id === strategyVersionId;
  }

  /**
   * Lists audit events newest first and verifies the chain.
   * @param accountId Account to keep; every account when omitted.
   * @param limit Maximum number of events; the newest are kept.
   * @return Events and whether the whole chain, not only the returned
   *     events, verifies.
   */
  async listAuditEvents(
    accountId?: string,
    limit = 200
  ): Promise<AuditEventList> {
    return this.audit.list(accountId, limit);
  }

  /**
   * Lists the deployments created so far.
   * @return Deployments.
   */
  async listDeployments(): Promise<DeploymentList> {
    return {deployments: [...this.deployments.values()]};
  }

  /**
   * Creates a deployment; AUTO_LIVE waits for consent that DEMO never grants.
   * @param request Deployment request.
   * @return Deployment, `ENABLED` or (for AUTO_LIVE) `PENDING_CONSENT`.
   * @throws `ApiError` (404 `NOT_FOUND`) when the account is unknown.
   */
  async createDeployment(request: DeploymentRequest): Promise<Deployment> {
    if (!this.spec(request.account_id)) {
      throw apiError(404, 'NOT_FOUND', 'Unknown account.');
    }
    const now = this.now();
    const deployment: Deployment = {
      deployment_id: this.nextId('demo-dep'),
      tenant_id: DEMO_TENANT_ID,
      strategy_version_id: request.strategy_version_id,
      account_id: request.account_id,
      mode: request.mode,
      state: request.mode === 'AUTO_LIVE' ? 'PENDING_CONSENT' : 'ENABLED',
      limits: request.limits,
      sizing: request.sizing,
      live_consent: null,
      created_at_ms: now,
      updated_at_ms: now,
    };
    this.deployments.set(deployment.deployment_id, deployment);
    this.audit.record(
      'deployment.create',
      'deployment',
      deployment.deployment_id,
      {
        mode: request.mode,
      }
    );
    return deployment;
  }

  /**
   * Disables a deployment.
   * @param deploymentId Deployment id.
   * @return Updated deployment.
   * @throws `ApiError` (404 `NOT_FOUND`) when the deployment is unknown.
   */
  async disableDeployment(deploymentId: string): Promise<Deployment> {
    const deployment = this.deployments.get(deploymentId);
    if (!deployment) throw apiError(404, 'NOT_FOUND', 'Deployment not found.');
    const next: Deployment = {
      ...deployment,
      state: 'DISABLED',
      updated_at_ms: this.now(),
    };
    this.deployments.set(deploymentId, next);
    this.audit.record('deployment.disable', 'deployment', deploymentId, {});
    return next;
  }
}
