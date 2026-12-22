/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Order ticket: draft → preview → confirm. Every order goes to
 * the execution engine as an intent; the browser never signs or sends venue
 * orders. Submitting shows the venue-reported state, never an assumed fill.
 *
 * Perpetuals keep leverage, reduce-only and attached stop/target. Stocks
 * and ETFs route to a broker account (IBKR, Interactive Brokers, for
 * Nasdaq/NYSE/Cboe; SinoPac or Cathay for TWSE, the Taiwan Stock Exchange,
 * and TPEx, the Taipei Exchange) with cash-equity rules: whole shares or
 * Taiwan board/odd lots, tick-ladder prices inside the daily price limit,
 * DAY/GTC, IBKR's outside-RTH (regular trading hours) flag and market-hours
 * notices from the session calendar. Published rates have no ticket.
 *
 * Decimals: prices and quantities stay the strings the user typed.
 * `buildIntentRequest` strips thousands separators, parses them into
 * `Decimal`s, floors the quantity to the lot size, rounds prices to the
 * tick (with a warning) and sends decimal strings; hints and the preview
 * format decimal strings with `formatStep`/`formatFixed`. Typed values
 * never pass through a binary float. Prices picked on the chart (context
 * menu, dragged lines) start as float coordinates and become decimals
 * rounded to the tick before they reach the ticket. Only the
 * reward-to-risk ratio stays a `number`, for display.
 *
 * LIVE needs three things: the server's permission for the account
 * (`modeAvailability`), a server-side arming of the account, and a dedicated
 * confirmation. Choosing Live on an unarmed account opens `ArmLivePanel`,
 * which sends a step-up code that the execution engine verifies; the ticket
 * then shows the armed-until time from `live_armed_until_ms` and can disarm.
 * Confirming a LIVE preview opens `LiveConfirmDialog` before anything is
 * sent. When the engine answers `LIVE_NOT_ARMED` (the arming expired or was
 * revoked elsewhere), the ticket forgets its local answer, returns to paper
 * and asks to arm again.
 */

'use client';
import {
  accountInstrumentMismatch,
  accountOrderTypes,
  boardLotOf,
  buildIntentRequest,
  canConfirm,
  describeAction,
  equityTimeInForce,
  formatEquityPrice,
  formatShares,
  formatStep,
  isBusy,
  isCashEquityId,
  isRateInstrumentId,
  liveArmedUntil,
  liveNotArmed,
  marketHoursNotice,
  modeAvailability,
  needsLimitPrice,
  needsTriggerPrice,
  oddLotAvailable,
  orderStateLabel,
  outsideRthSupport,
  preferredAccount,
  priceLimitBand,
  quantityFromRisk,
  rateNotice,
  rewardToRisk,
  tickAt,
  TIME_IN_FORCE_NAMES,
  tradingVenueName,
  type TicketInputs,
} from '@joseph/chart-trading';
import {
  Decimal,
  instrumentCalendarId,
  type AccountSummary,
  type TimeInForce,
} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {AmendPanel} from './amend-panel';
import {CancelPanel, ClosePanel} from './chart-trade-panels';
import {ArmLivePanel, LiveConfirmDialog} from './live-trading';
import {groupedShares, TYPE_OPTIONS} from './order-ticket-helpers';
import styles from './trading.module.css';
import {TicketPreview} from './ticket-preview';
import type {TradingRuntime} from './trading-runtime';
import {AccountStatusLine} from './ui/account-status';
import {errorMessage, useNow, usePolling} from './ui/hooks';
import {InstrumentLabel, ModeBadge, Notice} from './ui/primitives';

/** Props of the order ticket. */
export interface OrderTicketProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Trading runtime. */
  runtime: TradingRuntime;
}

/**
 * Re-renders the caller when the session calendars load new sessions.
 * @param ctx Feature context.
 * @return Counter that grows on every calendar update, for use as a memo
 *     dependency.
 */
function useCalendarRevision(ctx: WebFeatureContext): number {
  const [revision, setRevision] = useState(0);
  useEffect(
    () => ctx.calendars.subscribe(() => void setRevision(n => n + 1)),
    [ctx.calendars]
  );
  return revision;
}

/**
 * Renders the order ticket for the selected instrument and account.
 * @param props Feature context and trading runtime.
 * @return Ticket element; a notice only for a published rate.
 */
export function OrderTicket({ctx, runtime}: OrderTicketProps): ReactNode {
  const state = useStore(runtime.controller);
  const meta = useStore(runtime.meta);
  const amend = useStore(runtime.amend);
  const armed = useStore(runtime.liveArm);
  // Orders are never previewed or sent from a chart in bar replay.
  const replay = useStore(ctx.selection).replay === true;
  const now = useNow(1000);
  const uid = useId();
  const calendarRevision = useCalendarRevision(ctx);
  // Each poll remembers when it started, so a server answer on arming
  // that arrived later wins until the next poll reports the arming.
  const accounts = usePolling(
    async () => {
      const startedMs = Date.now();
      const list = await ctx.clients.execution.listAccounts();
      return {...list, startedMs};
    },
    'accounts',
    10_000
  );
  const {inputs} = state;
  const equity = isCashEquityId(inputs.instrumentId);
  const rate = isRateInstrumentId(inputs.instrumentId);
  const precision =
    meta.instrumentId === inputs.instrumentId ? meta.precision : null;
  const accountList = useMemo(
    () => accounts.data?.accounts ?? [],
    [accounts.data]
  );
  const account: AccountSummary | null =
    accountList.find(a => a.account_id === inputs.accountId) ??
    preferredAccount(accountList, inputs.instrumentId, null, precision);
  const reference =
    meta.instrumentId === inputs.instrumentId ? (meta.reference ?? null) : null;
  const busy = isBusy(state);

  // Route to an account that trades the instrument: on first load, and when
  // the instrument changes (stocks wait for their registry entry, which
  // carries the calendar).
  const routed = useRef<string | null>(null);
  const routeKey = equity && !precision ? null : inputs.instrumentId;
  useEffect(() => {
    if (busy || accountList.length === 0 || routeKey === null) return;
    const changed = routed.current !== routeKey;
    routed.current = routeKey;
    const preferred = preferredAccount(
      accountList,
      inputs.instrumentId,
      inputs.accountId,
      precision
    );
    if (!preferred || preferred.account_id === inputs.accountId) return;
    if (!inputs.accountId || changed) {
      runtime.controller.edit({accountId: preferred.account_id});
    }
  }, [
    accountList,
    routeKey,
    busy,
    inputs.accountId,
    inputs.instrumentId,
    precision,
    runtime.controller,
  ]);

  // Keep equity-only choices valid for the instrument and account.
  const oddAvailable = precision ? oddLotAvailable(account, precision) : false;
  const oddLot =
    equity && oddAvailable && inputs.lotMode === 'odd' && !!precision;
  const tifChoice = useMemo(
    () => equityTimeInForce(account, oddLot ? 'odd' : 'board'),
    [account, oddLot]
  );
  const rth = outsideRthSupport(account);
  const orderTypes = useMemo(() => {
    if (!account) return TYPE_OPTIONS;
    const offered = accountOrderTypes(
      account,
      TYPE_OPTIONS.map(o => o.type)
    );
    return TYPE_OPTIONS.filter(o => offered.includes(o.type));
  }, [account]);
  // Securities start on DAY (when offered) each time one is selected.
  const tifDefaulted = useRef<string | null>(null);
  useEffect(() => {
    if (busy) return;
    const patch: Partial<TicketInputs> = {};
    const fresh = equity && tifDefaulted.current !== inputs.instrumentId;
    if (equity && account && tifChoice.options.length > 0) {
      tifDefaulted.current = inputs.instrumentId;
      if (fresh && tifChoice.options[0] !== inputs.timeInForce) {
        patch.timeInForce = tifChoice.options[0] ?? 'DAY';
      }
    }
    if (!equity) tifDefaulted.current = null;
    if (
      equity &&
      account &&
      tifChoice.options.length > 0 &&
      !tifChoice.options.includes(inputs.timeInForce)
    ) {
      patch.timeInForce = tifChoice.options[0] ?? 'DAY';
    }
    if (!equity && inputs.timeInForce === 'DAY') patch.timeInForce = 'GTC';
    // Intraday odd lots are limit DAY (ROD) orders only.
    if (oddLot && inputs.orderType !== 'limit') patch.orderType = 'limit';
    if (equity && precision && inputs.lotMode === 'odd' && !oddAvailable) {
      patch.lotMode = 'board';
    }
    if (inputs.outsideRth && (!equity || !rth.shown)) patch.outsideRth = false;
    if (
      equity &&
      !oddLot &&
      orderTypes.length > 0 &&
      !orderTypes.some(o => o.type === inputs.orderType)
    ) {
      patch.orderType = orderTypes[0]?.type ?? 'limit';
    }
    if (equity && (inputs.leverage || inputs.reduceOnly)) {
      patch.leverage = '';
      patch.reduceOnly = false;
    }
    if (Object.keys(patch).length > 0) runtime.controller.edit(patch);
  }, [
    busy,
    equity,
    account,
    tifChoice,
    rth.shown,
    orderTypes,
    oddLot,
    oddAvailable,
    precision,
    inputs.instrumentId,
    inputs.lotMode,
    inputs.timeInForce,
    inputs.outsideRth,
    inputs.orderType,
    inputs.leverage,
    inputs.reduceOnly,
    runtime.controller,
  ]);

  // Cash-equity rules read the account, the previous close and the session
  // calendar (closed-market rules) when the order is previewed.
  const calendar = useMemo(() => {
    void calendarRevision;
    return equity
      ? ctx.calendars.calendar(
          instrumentCalendarId(inputs.instrumentId, precision)
        )
      : null;
  }, [calendarRevision, equity, ctx.calendars, inputs.instrumentId, precision]);
  useEffect(() => {
    runtime.controller.setContext({account, reference, calendar, nowMs: now});
  }, [runtime.controller, account, reference, calendar, now]);

  // The execution engine owns the arming: its newest answer (a grant or
  // revoke response, else the account poll) says until when LIVE is armed.
  // An expired or revoked arm (or another account) drops back to paper.
  const answer = account ? armed[account.account_id] : undefined;
  const armedUntil =
    liveArmedUntil(
      account && answer && answer.atMs >= (accounts.data?.startedMs ?? 0)
        ? {...account, live_armed_until_ms: answer.untilMs}
        : account,
      now
    ) ?? 0;
  const liveArmed = armedUntil > now;
  const rememberArming = (accountId: string, untilMs: number | null) =>
    void runtime.liveArm.update(all => ({
      ...all,
      [accountId]: {untilMs, atMs: Date.now()},
    }));
  useEffect(() => {
    if (inputs.mode === 'LIVE' && !liveArmed && !busy) {
      runtime.controller.edit({mode: 'PAPER'});
      ctx.notifier.notify(
        translate(
          'Live trading was disarmed; the ticket is back in paper mode.',
          'features-trading'
        ),
        'info'
      );
    }
  }, [inputs.mode, liveArmed, busy, runtime.controller, ctx.notifier]);
  const [arming, setArming] = useState(false);
  const [armReason, setArmReason] = useState<string | null>(null);
  const [liveConfirm, setLiveConfirm] = useState(false);

  // The engine refused a LIVE order because the account is not armed: the
  // local view was stale (expired or disarmed elsewhere). Forget it and ask
  // to arm again.
  const notArmedAccount =
    account &&
    inputs.mode === 'LIVE' &&
    ((state.preview !== null &&
      state.previewRevision === state.inputRevision &&
      liveNotArmed(state.preview.risk)) ||
      (state.phase === 'SUBMITTED' && liveNotArmed(state.result?.risk)) ||
      state.error?.code === 'LIVE_NOT_ARMED')
      ? account.account_id
      : null;
  useEffect(() => {
    if (!notArmedAccount) return;
    runtime.liveArm.update(all => ({
      ...all,
      [notArmedAccount]: {untilMs: null, atMs: Date.now()},
    }));
    setArmReason(
      translate(
        'The execution engine refused this LIVE order: live trading is not armed for this account (the arming expired or was disarmed). Arm again to continue.',
        'features-trading'
      )
    );
    setArming(true);
  }, [notArmedAccount, runtime.liveArm]);

  const disarm = async (target: AccountSummary) => {
    runtime.controller.edit({mode: 'PAPER'});
    try {
      const summary = await ctx.clients.execution.revokeAccountLiveConsent(
        target.account_id
      );
      rememberArming(target.account_id, summary.live_armed_until_ms ?? null);
      ctx.notifier.notify(
        translate('Live trading disarmed for {{label}}.', 'features-trading', {
          label: target.label,
        }),
        'info'
      );
    } catch (err) {
      ctx.notifier.notify(
        translate(
          'The execution engine did not confirm disarming: {{error}}',
          'features-trading',
          {error: errorMessage(err)}
        ),
        'error'
      );
    }
    accounts.refresh();
  };

  const modes = useMemo(() => modeAvailability(account), [account]);
  const built = useMemo(
    () =>
      buildIntentRequest(inputs, precision, meta.mark, {
        account,
        reference,
        calendar,
        nowMs: now,
      }),
    [inputs, precision, meta.mark, account, reference, calendar, now]
  );
  const [attempted, setAttempted] = useState(false);
  // A field's errors show once the user tried to preview or typed into it,
  // so an empty draft is not covered in red. Order-level issues and choices
  // (selects, toggles), which always hold a value, show at once; warnings
  // show regardless (see `errorsFor`).
  const touched = (name: string): boolean => {
    if (attempted || name === 'notional' || name === 'instrumentId') {
      return true;
    }
    if (
      name === 'accountId' ||
      name === 'timeInForce' ||
      name === 'outsideRth' ||
      name === 'orderType' ||
      name === 'lotMode'
    ) {
      return true;
    }
    // `TicketInputs` has no index signature; `name` is one of its keys.
    const value = (inputs as unknown as Record<string, unknown>)[name];
    return typeof value === 'string' ? value.trim() !== '' : true;
  };
  const errorsFor = (field: string) =>
    built.issues.filter(
      i => i.field === field && (i.severity === 'warning' || touched(field))
    );
  const edit = (patch: Partial<TicketInputs>) =>
    void runtime.controller.edit(patch);
  const previewCurrent =
    state.preview !== null && state.previewRevision === state.inputRevision;
  const base = precision?.key.canonical_base ?? '';
  const currency = precision?.key.quote ?? account?.currency ?? '';

  // "Size from risk" (perpetuals): the quantity that loses `riskPct` percent
  // of account equity between the entry (limit, trigger, else mark) and the
  // stop-loss, floored to the lot size. Typed prices may carry thousands
  // separators, which `Decimal` does not accept, so they are removed first.
  const [riskPct, setRiskPct] = useState('0.5');
  const riskQty = useMemo(() => {
    if (equity || !account?.equity || !precision || !Decimal.isValid(riskPct)) {
      return null;
    }
    const entry = built.limitPrice ?? built.triggerPrice ?? meta.mark;
    const stopText = inputs.stopLoss.replace(/,/g, '').trim();
    if (!entry || !Decimal.isValid(stopText)) return null;
    return quantityFromRisk({
      equity: Decimal.parse(account.equity),
      riskPct: Decimal.parse(riskPct),
      entry,
      stop: Decimal.parse(stopText),
      lotSize: Decimal.parse(precision.lot_size),
    });
  }, [
    equity,
    account,
    precision,
    riskPct,
    built.limitPrice,
    built.triggerPrice,
    meta.mark,
    inputs.stopLoss,
  ]);

  // Reward to risk (R multiple) of the attached target and stop, perpetuals
  // only.
  const rr = useMemo(() => {
    if (equity) return null;
    const entry = built.limitPrice ?? built.triggerPrice ?? meta.mark;
    const sl = inputs.stopLoss.replace(/,/g, '').trim();
    const tp = inputs.takeProfit.replace(/,/g, '').trim();
    if (!entry || !Decimal.isValid(sl) || !Decimal.isValid(tp)) return null;
    return rewardToRisk(
      inputs.side,
      entry,
      Decimal.parse(sl),
      Decimal.parse(tp)
    );
  }, [
    equity,
    built.limitPrice,
    built.triggerPrice,
    meta.mark,
    inputs.side,
    inputs.stopLoss,
    inputs.takeProfit,
  ]);

  const hoursNotice = useMemo(() => {
    if (!calendar) return null;
    return marketHoursNotice(calendar, now, {
      orderType: inputs.orderType,
      timeInForce: inputs.timeInForce,
      outsideRth: inputs.outsideRth === true,
      queueMarket: account?.capabilities.queue_market_when_closed === true,
      market: precision?.listing_exchange ?? null,
    });
  }, [
    calendar,
    account,
    precision,
    inputs.orderType,
    inputs.timeInForce,
    inputs.outsideRth,
    now,
  ]);

  const fieldId = (name: string) => `${uid}-${name}`;
  const field = (
    name: keyof TicketInputs,
    label: string,
    input: ReactNode,
    hint?: ReactNode
  ) => {
    const issues = errorsFor(name);
    return (
      <div className="j-field">
        <label className="j-label" htmlFor={fieldId(name)}>
          {label}
        </label>
        {input}
        <span id={`${fieldId(name)}-desc`} className={styles.describe}>
          {issues.map(issue => (
            <span
              key={issue.message}
              className={
                issue.severity === 'error' ? 'j-field__error' : 'j-field__hint'
              }
            >
              {issue.message}
            </span>
          ))}
          {hint && issues.length === 0 && (
            <span className="j-field__hint">{hint}</span>
          )}
        </span>
      </div>
    );
  };

  const text = (
    name:
      | 'quantity'
      | 'limitPrice'
      | 'triggerPrice'
      | 'leverage'
      | 'stopLoss'
      | 'takeProfit',
    placeholder = ''
  ) => (
    <input
      id={fieldId(name)}
      aria-describedby={`${fieldId(name)}-desc`}
      className="j-input j-tabular"
      inputMode="decimal"
      value={inputs[name]}
      placeholder={placeholder}
      aria-invalid={errorsFor(name).some(i => i.severity === 'error')}
      disabled={busy}
      onChange={e => void edit({[name]: e.target.value})}
    />
  );

  if (rate) {
    return (
      <section
        className={`j-panel ${styles.ticket}`}
        aria-label={translate('Order ticket', 'features-trading')}
        data-testid="order-ticket"
      >
        <header className="j-panel__header">
          <h2>{translate('Order ticket', 'features-trading')}</h2>
          <InstrumentLabel instrumentId={inputs.instrumentId} />
        </header>
        <div className={`j-panel__body ${styles.rate}`}>
          <Notice tone="info">
            <span data-testid="rate-no-ticket">
              {rateNotice(inputs.instrumentId, precision?.name ?? null)}
            </span>
          </Notice>
        </div>
      </section>
    );
  }

  const remainingMs = state.preview ? state.preview.expires_at_ms - now : 0;
  const confirmLabel =
    state.preview && precision
      ? describeAction(state.preview.normalized, precision)
      : translate('Confirm order', 'features-trading');
  const liveOrder = state.preview?.normalized.mode === 'LIVE';
  const lot = precision ? boardLotOf(precision) : null;
  const lotMode = oddLot ? 'odd' : 'board';
  const sharesHint = (() => {
    if (!equity || !precision) return undefined;
    if (built.quantity && !built.quantity.isZero()) {
      return `= ${formatShares(precision, built.quantity)}`;
    }
    // 張 is a Taiwan board lot; an odd lot is anything below one.
    if (lot && lotMode === 'board') {
      return translate('1 張 = {{lot}} shares', 'features-trading', {
        lot: groupedShares(lot),
      });
    }
    if (lot) {
      return translate('Odd lot: 1 to {{max}} shares', 'features-trading', {
        max: groupedShares(lot.sub(Decimal.parse('1'))),
      });
    }
    return translate('Whole shares', 'features-trading');
  })();
  // Securities have price-dependent ticks (a tick ladder) and a daily limit
  // band around the previous close; the hint shows both for the typed price.
  const priceHint = (() => {
    if (!equity || !precision) return undefined;
    const at = built.limitPrice ?? built.triggerPrice ?? meta.mark;
    const parts: string[] = [];
    if (at) {
      const tick = tickAt(precision, at);
      const tickText = tick.normalize().toString();
      const ladder =
        (precision.tick_ladder ?? []).length > 0
          ? ` ${translate('({{exchange}} ladder)', 'features-trading', {
              exchange: precision.listing_exchange ?? 'exchange',
            })}`
          : '';
      parts.push(
        currency
          ? translate(
              'Tick {{tick}} {{currency}} at this price{{ladder}}',
              'features-trading',
              {
                tick: tickText,
                currency,
                ladder,
              }
            )
          : translate(
              'Tick {{tick}} at this price{{ladder}}',
              'features-trading',
              {
                tick: tickText,
                ladder,
              }
            )
      );
    }
    const band = priceLimitBand(precision, reference);
    if (band) {
      parts.push(
        translate(
          "today's limit {{lower}} – {{upper}} (±{{pct}}% of {{reference}})",
          'features-trading',
          {
            lower: formatEquityPrice(precision, band.lower),
            upper: formatEquityPrice(precision, band.upper),
            pct: band.pct.toString(),
            reference: formatEquityPrice(precision, band.reference),
          }
        )
      );
    }
    return parts.length > 0 ? parts.join('; ') : undefined;
  })();

  const accountOptionLabel = (a: AccountSummary) => {
    const mismatch = accountInstrumentMismatch(
      a,
      inputs.instrumentId,
      precision
    );
    // The broker name is in the status line; keep the option short.
    const venue = tradingVenueName(a.venue).split(' ')[0] ?? '';
    const named = a.venue === 'mock' || a.label.includes(venue);
    return `${a.label}${named ? '' : ` · ${venue}`}${
      mismatch
        ? ` ${translate('(not for this instrument)', 'features-trading')}`
        : ''
    }`;
  };

  return (
    <section
      className={`j-panel ${styles.ticket}`}
      aria-label={translate('Order ticket', 'features-trading')}
      data-testid="order-ticket"
    >
      <header className="j-panel__header">
        <h2>{translate('Order ticket', 'features-trading')}</h2>
        <InstrumentLabel instrumentId={inputs.instrumentId} />
        <span className={styles.grow} />
        <ModeBadge mode={inputs.mode} />
        {ctx.clients.demo && (
          <span className="j-badge j-badge--demo">
            {translate('Demo', 'features-trading')}
          </span>
        )}
      </header>
      <div className={`j-panel__body ${styles.body}`}>
        {replay && (
          <Notice tone="warning">
            {translate(
              'The active chart is in bar replay. Trading is off until you go back to live data.',
              'features-trading'
            )}
          </Notice>
        )}
        {amend && !replay && <AmendPanel ctx={ctx} runtime={runtime} />}
        {!replay && <CancelPanel ctx={ctx} runtime={runtime} />}
        {!replay && <ClosePanel ctx={ctx} runtime={runtime} />}
        {meta.error && <Notice tone="warning">{meta.error}</Notice>}
        {accounts.error && (
          <Notice tone="danger">
            {translate(
              'Accounts could not be loaded: {{error}}',
              'features-trading',
              {
                error: accounts.error,
              }
            )}
          </Notice>
        )}
        {field(
          'accountId',
          translate('Account', 'features-trading'),
          <select
            id={fieldId('accountId')}
            className="j-select"
            value={inputs.accountId ?? ''}
            disabled={busy}
            onChange={e => void edit({accountId: e.target.value || null})}
          >
            {!accountList.length && (
              <option value="">
                {translate('No accounts', 'features-trading')}
              </option>
            )}
            {accountList.map(a => (
              <option key={a.account_id} value={a.account_id}>
                {accountOptionLabel(a)}
              </option>
            ))}
          </select>,
          account && account.venue !== 'mock' ? (
            <AccountStatusLine account={account} />
          ) : undefined
        )}
        <div className="j-field">
          <span className="j-label" id="ticket-mode-label">
            {translate('Mode', 'features-trading')}
          </span>
          <div
            className="j-segmented"
            role="group"
            aria-labelledby="ticket-mode-label"
          >
            {modes.map(m => (
              <button
                key={m.mode}
                type="button"
                aria-pressed={inputs.mode === m.mode}
                disabled={!m.available || busy}
                title={m.reason ?? undefined}
                onClick={() => {
                  // Live on an unarmed account opens the arming step; the
                  // mode switches only once the engine has armed it.
                  if (m.mode === 'LIVE' && !liveArmed) {
                    setArmReason(null);
                    setArming(true);
                    return;
                  }
                  setArming(false);
                  edit({mode: m.mode});
                }}
              >
                {m.mode === 'LIVE'
                  ? translate('Live', 'features-trading')
                  : m.mode === 'PAPER'
                    ? translate('Paper', 'features-trading')
                    : translate('Shadow', 'features-trading')}
              </button>
            ))}
          </div>
          {modes.find(m => m.mode === 'LIVE' && !m.available) && (
            <span className="j-field__hint" data-testid="live-disabled-reason">
              {modes.find(m => m.mode === 'LIVE')?.reason}
            </span>
          )}
          {inputs.mode === 'LIVE' && liveArmed && account && (
            <span className={styles.armed} data-testid="live-armed">
              <span className="j-badge j-badge--ask">
                {translate('Live armed', 'features-trading')}
              </span>
              <span className="j-field__hint" data-testid="live-armed-until">
                {translate('{{label}} until {{time}} UTC', 'features-trading', {
                  label: account.label,
                  time: new Date(armedUntil).toISOString().slice(11, 16),
                })}
              </span>
              <button
                type="button"
                className="j-btn j-btn--sm j-btn--ghost"
                disabled={busy}
                onClick={() => void disarm(account)}
              >
                {translate('Disarm', 'features-trading')}
              </button>
            </span>
          )}
        </div>
        {arming && account && (
          <ArmLivePanel
            account={account}
            client={ctx.clients.execution}
            demo={ctx.clients.demo}
            reason={armReason}
            onArmed={summary => {
              rememberArming(
                account.account_id,
                summary.live_armed_until_ms ?? null
              );
              setArming(false);
              setArmReason(null);
              edit({mode: 'LIVE'});
              accounts.refresh();
            }}
            onCancel={() => {
              setArming(false);
              setArmReason(null);
            }}
          />
        )}
        {hoursNotice && (
          <div data-testid="market-hours">
            <Notice tone={hoursNotice.tone}>{hoursNotice.text}</Notice>
          </div>
        )}
        <div
          className={styles.sides}
          role="group"
          aria-label={translate('Side', 'features-trading')}
        >
          <button
            type="button"
            className={`j-btn ${inputs.side === 'buy' ? 'j-btn--bid' : ''}`}
            aria-pressed={inputs.side === 'buy'}
            disabled={busy}
            onClick={() => void edit({side: 'buy'})}
          >
            {translate('Buy', 'features-trading')}
          </button>
          <button
            type="button"
            className={`j-btn ${inputs.side === 'sell' ? 'j-btn--ask' : ''}`}
            aria-pressed={inputs.side === 'sell'}
            disabled={busy}
            onClick={() => void edit({side: 'sell'})}
          >
            {translate('Sell', 'features-trading')}
          </button>
        </div>
        <div
          className="j-segmented"
          role="group"
          aria-label={translate('Order type', 'features-trading')}
        >
          {orderTypes.map(option => (
            <button
              key={option.type}
              type="button"
              aria-pressed={inputs.orderType === option.type}
              disabled={busy || (oddLot && option.type !== 'limit')}
              title={
                oddLot && option.type !== 'limit'
                  ? translate(
                      'Intraday odd lots are limit orders only',
                      'features-trading'
                    )
                  : undefined
              }
              onClick={() => void edit({orderType: option.type})}
            >
              {translate(option.label, 'features-trading')}
            </button>
          ))}
        </div>
        {errorsFor('orderType').map(issue => (
          <span
            key={issue.message}
            className="j-field__error"
            data-testid="order-type-error"
          >
            {issue.message}
          </span>
        ))}
        {equity ? (
          <>
            {lot && (
              <div className={styles.lots}>
                <span className="j-label" id={fieldId('lot-label')}>
                  {translate('Lot', 'features-trading')}
                </span>
                <div
                  className="j-segmented"
                  role="group"
                  aria-labelledby={fieldId('lot-label')}
                  data-testid="lot-mode"
                >
                  <button
                    type="button"
                    aria-pressed={lotMode === 'board'}
                    disabled={busy}
                    onClick={() => void edit({lotMode: 'board', quantity: ''})}
                  >
                    {translate('Board lot (張)', 'features-trading')}
                  </button>
                  <button
                    type="button"
                    aria-pressed={lotMode === 'odd'}
                    disabled={busy || !oddAvailable}
                    title={
                      oddAvailable
                        ? undefined
                        : translate(
                            'This account cannot send intraday odd-lot orders',
                            'features-trading'
                          )
                    }
                    onClick={() =>
                      void edit({
                        lotMode: 'odd',
                        quantity: '',
                        orderType: 'limit',
                        timeInForce: 'DAY',
                      })
                    }
                  >
                    {translate('Odd lot (零股)', 'features-trading')}
                  </button>
                </div>
                <span className="j-field__hint" data-testid="lot-hint">
                  {oddLot
                    ? translate(
                        'Intraday odd lots are limit orders, DAY (ROD) only.',
                        'features-trading'
                      )
                    : oddAvailable
                      ? translate(
                          'Board lots take any order type; odd lots are limit DAY only.',
                          'features-trading'
                        )
                      : translate(
                          'This account trades board lots only.',
                          'features-trading'
                        )}
                </span>
              </div>
            )}
            {field(
              'quantity',
              lot && lotMode === 'board'
                ? translate(
                    'Quantity (張, {{lot}} shares each)',
                    'features-trading',
                    {
                      lot: groupedShares(lot),
                    }
                  )
                : translate('Quantity (shares)', 'features-trading'),
              text('quantity', lot && lotMode === 'board' ? '1' : '100'),
              sharesHint
            )}
            {needsLimitPrice(inputs.orderType) &&
              field(
                'limitPrice',
                currency
                  ? translate(
                      'Limit price ({{currency}})',
                      'features-trading',
                      {
                        currency,
                      }
                    )
                  : translate('Limit price', 'features-trading'),
                <div className={styles.inline}>
                  {text('limitPrice', meta.mark ? meta.mark.toString() : '')}
                  <button
                    type="button"
                    className="j-btn j-btn--sm j-btn--ghost"
                    disabled={!meta.mark || busy}
                    onClick={() =>
                      meta.mark && void edit({limitPrice: meta.mark.toString()})
                    }
                  >
                    {translate('Use last', 'features-trading')}
                  </button>
                </div>,
                priceHint
              )}
            {needsTriggerPrice(inputs.orderType) &&
              field(
                'triggerPrice',
                currency
                  ? translate(
                      'Trigger price ({{currency}})',
                      'features-trading',
                      {
                        currency,
                      }
                    )
                  : translate('Trigger price', 'features-trading'),
                text('triggerPrice'),
                priceHint
              )}
            {field(
              'timeInForce',
              translate('Time in force', 'features-trading'),
              <select
                id={fieldId('timeInForce')}
                className="j-select"
                value={inputs.timeInForce}
                disabled={busy}
                onChange={e =>
                  void edit({timeInForce: e.target.value as TimeInForce})
                }
              >
                {tifChoice.options.map(tif => (
                  <option key={tif} value={tif}>
                    {tif} · {TIME_IN_FORCE_NAMES[tif]}
                  </option>
                ))}
              </select>,
              tifChoice.note ?? undefined
            )}
            {rth.shown && (
              <div className="j-field">
                <label className="j-check">
                  <input
                    type="checkbox"
                    checked={inputs.outsideRth === true}
                    disabled={busy || !rth.enabled}
                    data-testid="outside-rth"
                    onChange={e => void edit({outsideRth: e.target.checked})}
                  />
                  {translate(
                    'Allow outside regular trading hours (IBKR)',
                    'features-trading'
                  )}
                </label>
                <span className={styles.describe}>
                  {errorsFor('outsideRth').map(issue => (
                    <span key={issue.message} className="j-field__error">
                      {issue.message}
                    </span>
                  ))}
                  {errorsFor('outsideRth').length === 0 && (
                    <span className="j-field__hint">
                      {rth.reason ??
                        translate(
                          'Limit orders may fill in pre-market and after-hours sessions.',
                          'features-trading'
                        )}
                    </span>
                  )}
                </span>
              </div>
            )}
          </>
        ) : (
          <>
            {field(
              'quantity',
              base
                ? translate('Quantity ({{base}})', 'features-trading', {base})
                : translate('Quantity', 'features-trading'),
              text('quantity', precision ? precision.lot_size : ''),
              precision
                ? translate(
                    'Lot size {{lot}}, minimum {{min}}',
                    'features-trading',
                    {
                      lot: precision.lot_size,
                      min: precision.min_qty,
                    }
                  )
                : undefined
            )}
            {needsLimitPrice(inputs.orderType) &&
              field(
                'limitPrice',
                translate('Limit price', 'features-trading'),
                <div className={styles.inline}>
                  {text('limitPrice', meta.mark ? meta.mark.toString() : '')}
                  <button
                    type="button"
                    className="j-btn j-btn--sm j-btn--ghost"
                    disabled={!meta.mark || busy}
                    onClick={() =>
                      meta.mark && void edit({limitPrice: meta.mark.toString()})
                    }
                  >
                    {translate('Use mark', 'features-trading')}
                  </button>
                </div>
              )}
            {needsTriggerPrice(inputs.orderType) && (
              <>
                {field(
                  'triggerPrice',
                  translate('Trigger price', 'features-trading'),
                  text('triggerPrice')
                )}
                {field(
                  'triggerBasis',
                  translate('Trigger on', 'features-trading'),
                  <select
                    id={fieldId('triggerBasis')}
                    className="j-select"
                    value={inputs.triggerBasis}
                    disabled={busy}
                    onChange={e =>
                      void edit({
                        triggerBasis: e.target
                          .value as TicketInputs['triggerBasis'],
                      })
                    }
                  >
                    <option value="mark">
                      {translate('Mark price', 'features-trading')}
                    </option>
                    <option value="last">
                      {translate('Last price', 'features-trading')}
                    </option>
                  </select>
                )}
              </>
            )}
            <div className={styles.row2}>
              {inputs.orderType !== 'market' &&
                field(
                  'timeInForce',
                  translate('Time in force', 'features-trading'),
                  <select
                    id={fieldId('timeInForce')}
                    className="j-select"
                    value={inputs.timeInForce}
                    disabled={busy}
                    onChange={e =>
                      void edit({
                        timeInForce: e.target.value as TimeInForce,
                      })
                    }
                  >
                    <option value="GTC">
                      {translate('Good till canceled', 'features-trading')}
                    </option>
                    <option value="IOC">
                      {translate('Immediate or cancel', 'features-trading')}
                    </option>
                    <option value="POST_ONLY">
                      {translate('Post only', 'features-trading')}
                    </option>
                  </select>
                )}
              {field(
                'leverage',
                translate('Leverage', 'features-trading'),
                text('leverage', translate('Venue default', 'features-trading'))
              )}
            </div>
            <label className="j-check">
              <input
                type="checkbox"
                checked={inputs.reduceOnly}
                disabled={busy}
                onChange={e => void edit({reduceOnly: e.target.checked})}
              />
              {translate('Reduce only', 'features-trading')}
            </label>
            <div className={styles.row2}>
              {field(
                'stopLoss',
                translate('Stop-loss', 'features-trading'),
                text('stopLoss', translate('Optional', 'features-trading'))
              )}
              {field(
                'takeProfit',
                translate('Take-profit', 'features-trading'),
                text('takeProfit', translate('Optional', 'features-trading'))
              )}
            </div>
            {rr && (
              <p className={styles.meta}>
                {translate(
                  'Reward to risk {{rr}}R at the entry price',
                  'features-trading',
                  {
                    rr: rr.toFixed(2),
                  }
                )}
              </p>
            )}
            <details className={styles.helper}>
              <summary>
                {translate('Size from risk', 'features-trading')}
              </summary>
              <div className={styles.inline}>
                <label className="j-field">
                  <span className="j-label">
                    {translate('Risk % of equity', 'features-trading')}
                  </span>
                  <input
                    className="j-input j-tabular"
                    inputMode="decimal"
                    value={riskPct}
                    onChange={e => void setRiskPct(e.target.value)}
                  />
                </label>
                <button
                  type="button"
                  className="j-btn j-btn--sm"
                  disabled={!riskQty || riskQty.isZero() || busy}
                  onClick={() =>
                    riskQty && void edit({quantity: riskQty.toString()})
                  }
                >
                  {riskQty && precision
                    ? translate('Use {{qty}} {{base}}', 'features-trading', {
                        qty: formatStep(riskQty.toString(), precision.lot_size),
                        base,
                      })
                    : translate('Set a stop-loss first', 'features-trading')}
                </button>
              </div>
              <span className="j-field__hint">
                {translate(
                  'Uses account equity and the stop distance; the server still checks every limit.',
                  'features-trading'
                )}
              </span>
            </details>
          </>
        )}
        {errorsFor('notional').map(issue => (
          <span key={issue.message} className="j-field__error">
            {issue.message}
          </span>
        ))}
        {errorsFor('instrumentId').map(issue => (
          <Notice key={issue.message} tone="warning">
            {issue.message}
          </Notice>
        ))}

        {previewCurrent && state.preview && (
          <TicketPreview
            preview={state.preview}
            phase={state.phase}
            equity={equity}
            precision={precision}
            base={base}
            currency={currency}
            feedState={meta.feedState}
            remainingMs={remainingMs}
          />
        )}

        {state.error && (
          <Notice
            tone={state.error.code === 'PREVIEW_EXPIRED' ? 'warning' : 'danger'}
          >
            {state.error.message}
            {state.phase === 'FAILED' &&
              state.idempotencyKey &&
              state.error.retryable && (
                <>
                  {' '}
                  <button
                    type="button"
                    className="j-btn j-btn--sm"
                    onClick={() => void runtime.controller.confirm()}
                  >
                    {translate('Retry the same order', 'features-trading')}
                  </button>
                </>
              )}
          </Notice>
        )}

        {state.phase === 'SUBMITTED' && state.result && (
          <div data-testid="ticket-result">
            {state.result.orders.length === 0 ? (
              <Notice tone="danger">
                {translate('Not placed: {{reason}}', 'features-trading', {
                  reason:
                    state.result.risk.checks.find(c => c.outcome === 'FAIL')
                      ?.message ??
                    translate(
                      'risk decision {{decision}}',
                      'features-trading',
                      {
                        decision: state.result.risk.decision,
                      }
                    ),
                })}
              </Notice>
            ) : (
              <Notice tone="info">
                {translate(
                  'Sent {{extra}}as {{states}}. The final state comes from the venue and appears under Orders.',
                  'features-trading',
                  {
                    extra: state.result.replayed
                      ? `${translate(
                          '(already received, not duplicated)',
                          'features-trading'
                        )} `
                      : '',
                    states: state.result.orders
                      .map(o => orderStateLabel(o.state).toLowerCase())
                      .join(', '),
                  }
                )}
              </Notice>
            )}
          </div>
        )}
      </div>
      <footer className={`j-panel__footer ${styles.footer}`}>
        {state.phase === 'SUBMITTED' ? (
          <button
            type="button"
            className="j-btn"
            onClick={() => void runtime.controller.dispatch({type: 'reset'})}
          >
            {translate('New order', 'features-trading')}
          </button>
        ) : (
          <>
            <button
              type="button"
              className="j-btn"
              disabled={busy || replay}
              onClick={() => {
                setAttempted(true);
                void runtime.controller.preview();
              }}
            >
              {state.phase === 'PREVIEWING'
                ? translate('Previewing…', 'features-trading')
                : previewCurrent
                  ? translate('Preview again', 'features-trading')
                  : translate('Preview order', 'features-trading')}
            </button>
            <button
              type="button"
              className={`j-btn ${inputs.side === 'buy' ? 'j-btn--bid' : 'j-btn--ask'}`}
              data-testid="confirm-order"
              // A failed submit that kept its idempotency key may be sent
              // again: the engine answers the same order, never a second one.
              disabled={
                replay ||
                (liveOrder && !liveArmed) ||
                (!canConfirm(state, now) &&
                  !(state.phase === 'FAILED' && state.idempotencyKey !== null))
              }
              aria-busy={state.phase === 'SUBMITTING'}
              onClick={() => {
                // A LIVE preview goes through the dedicated confirmation.
                if (liveOrder && state.phase === 'PREVIEWED') {
                  setLiveConfirm(true);
                  return;
                }
                void runtime.controller.confirm();
              }}
            >
              {state.phase === 'SUBMITTING' || state.phase === 'CONFIRMING'
                ? translate('Submitting…', 'features-trading')
                : liveOrder
                  ? translate('Review LIVE order…', 'features-trading')
                  : confirmLabel}
            </button>
          </>
        )}
      </footer>
      {liveConfirm && state.preview && account && precision && (
        <LiveConfirmDialog
          preview={state.preview}
          instrument={precision}
          account={account}
          busy={state.phase === 'SUBMITTING' || state.phase === 'CONFIRMING'}
          onCancel={() => void setLiveConfirm(false)}
          onConfirm={() => {
            setLiveConfirm(false);
            void runtime.controller.confirm();
          }}
        />
      )}
    </section>
  );
}
