/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Executions (fills), the audit log with chain verification,
 * and risk controls (kill switches with separate cancel and flatten
 * choices).
 */

'use client';
import {
  formatUtcDateTime,
  groupThousands,
  planKillSwitch,
  type KillSwitchPlan,
} from '@joseph/chart-trading';
import type {KillSwitchScope, KillSwitchState} from '@joseph/contracts';
import {translate} from '@joseph/i18n';
import {useState, type ReactNode} from 'react';
import {useStore, type WebFeatureContext} from '../../shell/react-bindings';
import {errorMessage} from '../trading/ui/hooks';
import {
  ConfirmDialog,
  EmptyState,
  InstrumentLabel,
  ModeBadge,
  Notice,
  SideText,
} from '../trading/ui/primitives';
import type {PortfolioRuntime} from './portfolio-store';
import styles from './portfolio.module.css';

/** Props shared by the activity views. */
export interface ActivityViewProps {
  /** Feature context. */
  ctx: WebFeatureContext;
  /** Portfolio runtime. */
  runtime: PortfolioRuntime;
}

/**
 * Renders executions (fills), newest first.
 * @param props Portfolio runtime (the context is unused).
 * @return Element, or an empty state once loaded without fills.
 */
export function FillsView({runtime}: ActivityViewProps): ReactNode {
  const state = useStore(runtime.state);
  if (state.loaded && state.fills.length === 0) {
    return (
      <EmptyState title={translate('No executions yet', 'features-other')}>
        {translate(
          'Fills reported by the venue appear here with price, quantity and fee.',
          'features-other'
        )}
      </EmptyState>
    );
  }
  return (
    <div className={styles.view}>
      <table
        className="j-table"
        aria-label={translate('Executions', 'features-other')}
      >
        <thead>
          <tr>
            <th>{translate('Time', 'features-other')}</th>
            <th>{translate('Instrument', 'features-other')}</th>
            <th>{translate('Side', 'features-other')}</th>
            <th className="j-num">{translate('Price', 'features-other')}</th>
            <th className="j-num">{translate('Qty', 'features-other')}</th>
            <th className="j-num">{translate('Fee', 'features-other')}</th>
            <th>{translate('Liquidity', 'features-other')}</th>
            <th>{translate('Mode', 'features-other')}</th>
          </tr>
        </thead>
        <tbody>
          {state.fills.map(fill => (
            <tr key={fill.fill_id}>
              <td className="j-tabular">{formatUtcDateTime(fill.ts_ms)}</td>
              <td>
                <InstrumentLabel instrumentId={fill.instrument_id} />
              </td>
              <td>
                <SideText side={fill.side} />
              </td>
              <td className="j-num">{groupThousands(fill.price)}</td>
              <td className="j-num">{groupThousands(fill.quantity_base)}</td>
              <td className="j-num">
                {fill.fee} {fill.fee_asset}
              </td>
              <td>{fill.liquidity}</td>
              <td>
                <ModeBadge mode={fill.mode} />
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/**
 * Renders the audit log with the hash-chain verification result.
 * @param props Portfolio runtime (the context is unused).
 * @return Element.
 */
export function AuditView({runtime}: ActivityViewProps): ReactNode {
  const state = useStore(runtime.state);
  const audit = state.audit;
  return (
    <div className={styles.view}>
      <div className={styles.toolbar}>
        {audit && (
          <span
            className={`j-badge ${audit.chain_valid ? 'j-badge--live' : 'j-badge--stale'}`}
            data-testid="audit-chain"
          >
            {audit.chain_valid
              ? translate('Chain verified', 'features-other')
              : translate(
                  'Chain broken: entries were altered or removed',
                  'features-other'
                )}
          </span>
        )}
        <span className="j-muted">
          {translate(
            'Append-only record of submits, cancels, amendments, kill switches and deployments.',
            'features-other'
          )}
        </span>
      </div>
      {audit && audit.events.length === 0 ? (
        <EmptyState title={translate('No audit events yet', 'features-other')}>
          {translate(
            'Every trading action you take is recorded here.',
            'features-other'
          )}
        </EmptyState>
      ) : (
        <table
          className="j-table"
          aria-label={translate('Audit log', 'features-other')}
        >
          <thead>
            <tr>
              <th>{translate('Time', 'features-other')}</th>
              <th>{translate('Action', 'features-other')}</th>
              <th>{translate('Entity', 'features-other')}</th>
              <th>{translate('Actor', 'features-other')}</th>
              <th>{translate('Hash', 'features-other')}</th>
            </tr>
          </thead>
          <tbody>
            {audit?.events.map(event => (
              <tr key={event.event_id}>
                <td className="j-tabular">{formatUtcDateTime(event.ts_ms)}</td>
                <td>{event.action}</td>
                <td>
                  {event.entity_type}{' '}
                  <span className="j-muted">{event.entity_id}</span>
                </td>
                <td>{event.actor}</td>
                <td className="j-muted" title={event.hash}>
                  {event.hash.slice(0, 10)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

/**
 * Renders the kill-switch controls: the engaged switches with release, and
 * a form that engages a global or account switch after a confirmation
 * stating its consequences.
 * @param props Feature context and portfolio runtime.
 * @return Element.
 */
export function RiskView({ctx, runtime}: ActivityViewProps): ReactNode {
  const state = useStore(runtime.state);
  const [scope, setScope] = useState<KillSwitchScope>('GLOBAL');
  const [accountId, setAccountId] = useState<string>('');
  const [reason, setReason] = useState('');
  const [cancelOrders, setCancelOrders] = useState(false);
  const [flatten, setFlatten] = useState(false);
  const [plan, setPlan] = useState<KillSwitchPlan | null>(null);
  const [formError, setFormError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const target =
    scope === 'ACCOUNT'
      ? accountId || state.accounts[0]?.account_id || null
      : null;
  const engaged = state.killSwitches.filter(s => s.engaged);

  // Builds the request to confirm: engaging uses the form, releasing an
  // engaged switch keeps its scope and target. Cancel and flatten apply
  // only when engaging.
  const prepare = (engage: boolean, existing?: KillSwitchState) => {
    const result = planKillSwitch({
      scope: existing?.scope ?? scope,
      targetId: existing ? (existing.target_id ?? null) : target,
      engage,
      cancelOpenOrders: engage && cancelOrders,
      flattenPositions: engage && flatten,
      reason: existing
        ? `Released: ${reason.trim() || existing.reason}`
        : reason,
    });
    if ('error' in result) {
      setFormError(result.error);
      return;
    }
    setFormError(null);
    setPlan(result);
  };
  const run = async () => {
    if (!plan) return;
    setBusy(true);
    try {
      await ctx.clients.execution.setKillSwitch(plan.request);
      ctx.notifier.notify(
        plan.request.engage
          ? translate(
              'Kill switch engaged. New opening orders are blocked.',
              'features-other'
            )
          : translate('Kill switch released.', 'features-other'),
        plan.request.engage ? 'warning' : 'success'
      );
      setPlan(null);
      setReason('');
      void runtime.refresh();
    } catch (err) {
      setFormError(errorMessage(err));
      setPlan(null);
    } finally {
      setBusy(false);
    }
  };
  const scopeName = (
    s: KillSwitchState | {scope: KillSwitchScope; target_id: string | null}
  ) =>
    s.scope === 'GLOBAL'
      ? 'global'
      : `${s.scope.toLowerCase()} ${s.target_id ?? ''}`;

  return (
    <div className={`${styles.view} ${styles.risk}`}>
      <section
        aria-label={translate('Engaged kill switches', 'features-other')}
      >
        {engaged.length === 0 ? (
          <p className="j-muted">
            {translate(
              'No kill switch is engaged. Strategies and manual orders follow their normal risk limits.',
              'features-other'
            )}
          </p>
        ) : (
          <ul className={styles.switches}>
            {engaged.map(s => (
              <li
                key={`${s.scope}:${s.target_id ?? ''}`}
                data-testid="engaged-switch"
              >
                <span className="j-badge j-badge--ask">
                  {translate('Engaged', 'features-other')}
                </span>{' '}
                {scopeName(s)}: {s.reason}
                <span className="j-muted">
                  {' '}
                  {translate('by {{actor}} at {{time}}', 'features-other', {
                    actor: s.actor,
                    time: formatUtcDateTime(s.changed_at_ms),
                  })}
                </span>
                <button
                  type="button"
                  className="j-btn j-btn--sm"
                  onClick={() => void prepare(false, s)}
                >
                  {translate(
                    'Release {{scope}} kill switch',
                    'features-other',
                    {
                      scope: scopeName(s),
                    }
                  )}
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>
      <fieldset className={styles.form}>
        <legend>{translate('Engage a kill switch', 'features-other')}</legend>
        <div
          className="j-segmented"
          role="group"
          aria-label={translate('Scope', 'features-other')}
        >
          <button
            type="button"
            aria-pressed={scope === 'GLOBAL'}
            onClick={() => void setScope('GLOBAL')}
          >
            {translate('Everything', 'features-other')}
          </button>
          <button
            type="button"
            aria-pressed={scope === 'ACCOUNT'}
            onClick={() => void setScope('ACCOUNT')}
          >
            {translate('One account', 'features-other')}
          </button>
        </div>
        {scope === 'ACCOUNT' && (
          <label className="j-field">
            <span className="j-label">
              {translate('Account', 'features-other')}
            </span>
            <select
              className="j-select"
              value={target ?? ''}
              onChange={e => void setAccountId(e.target.value)}
            >
              {state.accounts.map(a => (
                <option key={a.account_id} value={a.account_id}>
                  {a.label}
                </option>
              ))}
            </select>
          </label>
        )}
        <label className="j-field">
          <span className="j-label">
            {translate('Reason (recorded in the audit log)', 'features-other')}
          </span>
          <input
            className="j-input"
            value={reason}
            onChange={e => void setReason(e.target.value)}
          />
        </label>
        <label className="j-check">
          <input
            type="checkbox"
            checked={cancelOrders}
            onChange={e => void setCancelOrders(e.target.checked)}
          />
          {translate('Also cancel open orders', 'features-other')}
        </label>
        <label className="j-check">
          <input
            type="checkbox"
            checked={flatten}
            onChange={e => void setFlatten(e.target.checked)}
          />
          {translate(
            'Also close positions with reduce-only market orders',
            'features-other'
          )}
        </label>
        <p className="j-muted">
          {translate(
            'Engaging always blocks new opening orders. Canceling and closing only happen if you tick them.',
            'features-other'
          )}
        </p>
        {formError && <Notice tone="danger">{formError}</Notice>}
        <button
          type="button"
          className="j-btn j-btn--ask"
          onClick={() => void prepare(true)}
        >
          {translate('Review kill switch', 'features-other')}
        </button>
      </fieldset>
      {plan && (
        <ConfirmDialog
          title={
            plan.request.engage
              ? translate('Engage kill switch?', 'features-other')
              : translate('Release kill switch?', 'features-other')
          }
          confirmLabel={translate(
            plan.request.engage
              ? 'Engage {{scope}} kill switch'
              : 'Release {{scope}} kill switch',
            'features-other',
            {
              scope: scopeName({
                scope: plan.request.scope,
                target_id: plan.request.target_id ?? null,
              }),
            }
          )}
          tone={plan.request.engage ? 'ask' : 'primary'}
          busy={busy}
          onCancel={() => void setPlan(null)}
          onConfirm={() => void run()}
        >
          <ul data-testid="kill-switch-consequences">
            {plan.consequences.map(c => (
              <li key={c}>{c}</li>
            ))}
          </ul>
        </ConfirmDialog>
      )}
    </div>
  );
}
